//! Multiexec: typed keys go to all participating terminals and RDP blocks of a tab.
//!
//! The mode is kept per tab, only in memory (after a restart it is off). While it is on, every
//! terminal and RDP block of the tab takes part unless the user excluded it (chip "Multi" in the block
//! header); new blocks and blocks moved into the tab take part at once. Turning the mode off
//! forgets the exclusions.
//!
//! - **Participants** (chip on, coloured frame, count in the status bar): the terminal and RDP blocks
//!   of the tab that are not excluded. Never other views (files, logs, system, connections) and never
//!   a block in a detached window. Only the keyboard is spread, never the mouse; how a key typed in
//!   one kind of block reaches the other kind: `mxkeys.rs`.
//! - **Receivers**: the participants that take input right now (program runs, connected, no
//!   question in the block; an RDP block: connected). The others are marked as waiting: chip "Multi · wartet" with the
//!   reason as tooltip, dashed frame; the status bar counts only receivers ("3 von 4"). Typed keys are spread only if the focused block is a participant;
//!   otherwise they go to the focused block alone, as without the mode.
//!
//! Pasting is never spread; "Paste to all" in the status bar pastes into the receivers through the
//! paste protection (`pasteguard.rs`).

use std::collections::{BTreeMap, BTreeSet};

use tangram_layout::{BlockId, TabId};

use eframe::egui::{
    self, Align2, FontFamily, FontId, Id, Painter, Rect, Sense, Stroke, pos2, vec2,
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};

use crate::app::TangramApp;
use crate::block::LinkState;
use crate::palette::{self, AppColor, Tok};
use crate::style::{self, ChipColors, Tone};

/// Colour of the frame around participants, the chip "Multi" and the tab mark.
pub(crate) const COLOR: Tok = Tok(AppColor::Multiexec);
/// Symbol of the widget and the tab mark (Font Awesome).
pub(crate) const ICON: &str = "code-fork";
const STATUS_TEXT: Tok = Tok(AppColor::Text);
const STRONG: Tok = Tok(AppColor::TextStrong);
const BUTTON_BG: Tok = Tok(AppColor::ButtonBg);
const BUTTON_HOVER: Tok = Tok(AppColor::ButtonHover);
const BUTTON_BORDER: Tok = Tok(AppColor::Border);
/// Width of the frame around participants (the focus frame lies inside it).
pub(crate) const FRAME_WIDTH: f32 = 2.0;

/// Colours of the chip "Multi": filled in the Multiexec colour while the terminal takes part,
/// grey while it is excluded.
fn chip_colors(chip: Chip) -> ChipColors {
    let c = palette::color(AppColor::Multiexec);
    match chip {
        Chip::On => ChipColors {
            text: palette::color(AppColor::MultiexecText),
            border: c,
            fill: c,
        },
        // Muted: grey like an excluded chip, but with the Multiexec border.
        Chip::Waiting(_) => ChipColors {
            border: c,
            ..style::chip_colors(Tone::Neutral)
        },
        Chip::Off => style::chip_colors(Tone::Neutral),
    }
}

/// Why a participant does not take input right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// Its program does not run (ended, could not start).
    Ended,
    Connecting,
    Disconnected,
    /// A question or prompt waits in the block (password, host key, durable session, network
    /// folder, Enter to start).
    Question,
}

impl Wait {
    /// Tooltip of the chip "Multi · wartet".
    pub(crate) fn tip(self) -> Text {
        match self {
            Self::Ended => t::multiexec::wait_ended_tip(),
            Self::Connecting => t::multiexec::wait_connecting_tip(),
            Self::Disconnected => t::multiexec::wait_disconnected_tip(),
            Self::Question => t::multiexec::wait_question_tip(),
        }
    }
}

/// The chip "Multi" of a terminal or RDP block in a tab with the mode on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Chip {
    /// Takes part and gets the typed keys.
    On,
    /// Takes part but does not take input right now.
    Waiting(Wait),
    /// Excluded by the user.
    Off,
}

impl Chip {
    /// Takes part (frame, count): on or waiting.
    pub(crate) fn takes_part(self) -> bool {
        self != Self::Off
    }

    pub(crate) fn text(self) -> Text {
        match self {
            Self::Waiting(_) => t::multiexec::chip_waiting(),
            _ => t::multiexec::chip(),
        }
    }

    pub(crate) fn tip(self) -> Text {
        match self {
            Self::On => t::multiexec::chip_on_tip(),
            Self::Waiting(w) => w.tip(),
            Self::Off => t::multiexec::chip_off_tip(),
        }
    }
}

/// Paints the chip "Multi" into `rect`; an excluded terminal's chip is grey and struck through, a
/// waiting one grey with the Multiexec border.
pub(crate) fn paint_chip(p: &Painter, rect: Rect, text: &Text, chip: Chip) {
    let c = chip_colors(chip);
    style::paint_chip_colored_in(p, rect, text, c);
    if chip == Chip::Off {
        let y = rect.center().y;
        p.line_segment(
            [pos2(rect.min.x + 5.0, y), pos2(rect.max.x - 5.0, y)],
            Stroke::new(1.2, c.text),
        );
    }
}

/// The frame of a waiting participant: dashed in the Multiexec colour, inside `rect` (as wide as the
/// solid frame, so that the focus frame lies inside it the same way).
pub(crate) fn paint_dashed_frame(p: &Painter, rect: Rect) {
    let r = rect.shrink(FRAME_WIDTH / 2.0);
    let corners = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    p.extend(egui::Shape::dashed_line(
        &corners,
        Stroke::new(FRAME_WIDTH, COLOR),
        6.0,
        4.0,
    ));
}

/// The tabs with the mode on, each with its excluded blocks.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Multiexec {
    tabs: BTreeMap<TabId, BTreeSet<BlockId>>,
}

impl Multiexec {
    /// Whether the mode is on in `tab`.
    pub(crate) fn is_on(&self, tab: TabId) -> bool {
        self.tabs.contains_key(&tab)
    }

    /// Whether any tab has the mode on.
    pub(crate) fn any_on(&self) -> bool {
        !self.tabs.is_empty()
    }

    /// Turns the mode of `tab` on or off; off forgets the exclusions.
    pub(crate) fn set(&mut self, tab: TabId, on: bool) {
        if on {
            self.tabs.entry(tab).or_default();
        } else {
            self.tabs.remove(&tab);
        }
    }

    /// Switches the mode of `tab`; returns the new state.
    pub(crate) fn toggle(&mut self, tab: TabId) -> bool {
        let on = !self.is_on(tab);
        self.set(tab, on);
        on
    }

    /// Whether `block` is excluded in `tab` (only while the mode is on).
    pub(crate) fn is_excluded(&self, tab: TabId, block: BlockId) -> bool {
        self.tabs.get(&tab).is_some_and(|x| x.contains(&block))
    }

    /// Excludes `block` from the mode of `tab` or takes it back in. Nothing happens while the mode
    /// is off.
    pub(crate) fn toggle_excluded(&mut self, tab: TabId, block: BlockId) {
        if let Some(x) = self.tabs.get_mut(&tab)
            && !x.remove(&block)
        {
            x.insert(block);
        }
    }

    /// Forgets the tabs that do not exist any more and the exclusions of blocks that left their
    /// tab (closed, or moved to another tab: there they follow the state of that tab, and coming
    /// back they take part again). `blocks_of(tab)` gives the blocks of a tab, `None` if the tab is
    /// gone.
    pub(crate) fn prune(&mut self, blocks_of: impl Fn(TabId) -> Option<Vec<BlockId>>) {
        self.tabs.retain(|tab, excluded| match blocks_of(*tab) {
            Some(blocks) => {
                excluded.retain(|b| blocks.contains(b));
                true
            }
            None => false,
        });
    }

    /// The participants of `tab` among `blocks` (in this order): `terminal(b)` says whether a
    /// block is a terminal that may take part (no view, not detached). Empty while the mode is off.
    pub(crate) fn participants(
        &self,
        tab: TabId,
        blocks: &[BlockId],
        terminal: impl Fn(BlockId) -> bool,
    ) -> Vec<BlockId> {
        let Some(excluded) = self.tabs.get(&tab) else {
            return Vec::new();
        };
        blocks
            .iter()
            .copied()
            .filter(|b| !excluded.contains(b) && terminal(*b))
            .collect()
    }

    /// Where a key typed in `focused` goes: `focused` first, then the other receivers of `tab`.
    /// Only `focused` if the mode is off, or `focused` is no participant or takes no input itself
    /// (`live(b)`: the block takes input right now; the caller's own checks decide for `focused`).
    pub(crate) fn targets(
        &self,
        tab: TabId,
        focused: BlockId,
        blocks: &[BlockId],
        terminal: impl Fn(BlockId) -> bool,
        live: impl Fn(BlockId) -> bool,
    ) -> Vec<BlockId> {
        let participants = self.participants(tab, blocks, terminal);
        if !participants.contains(&focused) || !live(focused) {
            return vec![focused];
        }
        std::iter::once(focused)
            .chain(
                participants
                    .into_iter()
                    .filter(|b| *b != focused && live(*b)),
            )
            .collect()
    }
}

impl TangramApp {
    /// The Multiexec part of the status bar, from `left` on (only while the active tab has the mode
    /// on): "Multiexec: n blocks", "Paste to all", "End". Returns where the next part may start.
    pub(crate) fn paint_multiexec_status(
        &mut self,
        ui: &egui::Ui,
        p: &Painter,
        bar: Rect,
        left: f32,
    ) -> f32 {
        let Some(tab) = self.multiexec_active() else {
            return left;
        };
        let n = self.multiexec_participants(tab).len();
        let live = self.multiexec_receivers(tab).len();
        let cy = bar.center().y;
        let mut x = left + 6.0;
        // The count, as a chip in the Multiexec colour.
        let text = if live == n {
            t::multiexec::count(n)
        } else {
            t::multiexec::count_active(n, live)
        };
        let w = style::chip_width(p, &text);
        let chip = Rect::from_min_size(pos2(x, cy - style::CHIP_H / 2.0), vec2(w, style::CHIP_H));
        paint_chip(p, chip, &text, Chip::On);
        let wid = self.win.id.0;
        ui.interact(chip, Id::unique(("status-multi", wid)), Sense::hover())
            .on_hover_t(t::multiexec::count_tip());
        x = chip.max.x + 6.0;
        let blocked = self.paste_ask_open()
            || self.win.menu.is_some()
            || self.win.confirm.is_some()
            || self.win.about;
        let font = FontId::new(12.0, FontFamily::Proportional);
        let buttons = [
            (
                t::multiexec::paste_all(),
                t::multiexec::paste_all_tip(),
                0u8,
            ),
            (t::multiexec::end(), t::multiexec::end_tip(), 1u8),
        ];
        let mut clicked = None;
        for (label, tip, what) in buttons {
            let galley = p.layout_no_wrap_t(&label, font.clone(), STATUS_TEXT.c());
            let r = Rect::from_min_size(
                pos2(x, bar.min.y + 3.0),
                vec2(galley.size().x + 16.0, bar.height() - 6.0),
            );
            let resp = ui
                .interact(r, Id::unique(("status-multi-btn", wid, what)), Sense::CLICK)
                .on_hover_t(tip);
            let hovered = resp.hovered() && !blocked;
            p.rect_filled(
                r,
                style::round(style::RADIUS_SM),
                if hovered { BUTTON_HOVER } else { BUTTON_BG },
            );
            // A thin outline: in light designs the button colour is close to the bar's.
            p.rect_stroke(
                r,
                style::round(style::RADIUS_SM),
                Stroke::new(1.0, BUTTON_BORDER),
                egui::StrokeKind::Inside,
            );
            p.text_t(
                pos2(r.min.x + 8.0, r.center().y),
                Align2::LEFT_CENTER,
                &label,
                font.clone(),
                if hovered { STRONG } else { STATUS_TEXT }.c(),
            );
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() && !blocked {
                clicked = Some(what);
            }
            x = r.max.x + 6.0;
        }
        match clicked {
            Some(0) => self.paste_to_all(),
            Some(_) => self.end_multiexec(),
            None => {}
        }
        x
    }

    /// Whether block `id` may take part: a terminal block (no view) or an RDP block that is not in a
    /// detached window.
    pub(crate) fn multiexec_member(&self, id: BlockId) -> bool {
        ((self.blocks.contains_key(&id) && !self.is_view_block(id))
            || self.rdp.blocks.contains_key(&id))
            && self
                .session
                .locate_block(id)
                .is_some_and(|(w, _)| !self.window_is_detached(w))
    }

    /// Whether block `id` takes spread input right now: its program runs, it is connected (SSH)
    /// and no question waits in it (password, host key, durable session, network folder).
    pub(crate) fn multiexec_live(&self, id: BlockId) -> bool {
        self.multiexec_wait(id).is_none()
    }

    /// Why block `id` does not take spread input right now (`None`: it does).
    pub(crate) fn multiexec_wait(&self, id: BlockId) -> Option<Wait> {
        if let Some(r) = self.rdp.blocks.get(&id) {
            if self.dialog_of(id).is_some() {
                return Some(Wait::Question);
            }
            return rdp_wait(r.live().map(|l| &l.state));
        }
        let Some(b) = self.blocks.get(&id) else {
            return Some(Wait::Ended);
        };
        if b.net_ask.is_some() || b.waiting_for_enter {
            return Some(Wait::Question);
        }
        // An admin block before or during its UAC prompt: never started by spread input (one prompt per block,
        // only on the user's own click or Enter in it).
        if b.admin.as_ref().is_some_and(|a| {
            matches!(
                a.phase(),
                crate::admin::Phase::NeedsRights | crate::admin::Phase::Asking
            )
        }) {
            return Some(Wait::Question);
        }
        if !b.is_running() {
            return Some(Wait::Ended);
        }
        if self.dialog_of(id).is_some() || self.durable_asking(id) {
            return Some(Wait::Question);
        }
        let waiting = b
            .connection()
            .and_then(|k| self.remote.states.get(&k))
            .is_some_and(|s| *s == tangram_ssh::ConnState::WaitingForInput);
        match b.link_state(waiting) {
            None | Some(LinkState::Connected) => None,
            Some(LinkState::Connecting) => Some(Wait::Connecting),
            Some(LinkState::Waiting) => Some(Wait::Question),
            Some(LinkState::Disconnected) => Some(Wait::Disconnected),
        }
    }

    fn tab_blocks(&self, tab: TabId) -> Vec<BlockId> {
        self.session.tab(tab).map_or_else(Vec::new, |t| t.blocks())
    }

    /// The participants of `tab` (chip on, frame); empty while the mode is off.
    pub(crate) fn multiexec_participants(&self, tab: TabId) -> Vec<BlockId> {
        self.multiexec
            .participants(tab, &self.tab_blocks(tab), |b| self.multiexec_member(b))
    }

    /// The participants of `tab` that take input right now ("Paste to all").
    pub(crate) fn multiexec_receivers(&self, tab: TabId) -> Vec<BlockId> {
        let mut v = self.multiexec_participants(tab);
        v.retain(|b| self.multiexec_live(*b));
        v
    }

    /// Where a key typed in the focused block `focused` goes (`focused` first).
    pub(crate) fn multiexec_targets(&self, focused: BlockId) -> Vec<BlockId> {
        let Some((_, tab)) = self
            .session
            .locate_block(focused)
            .filter(|(_, t)| self.multiexec.is_on(*t))
        else {
            return vec![focused];
        };
        self.multiexec.targets(
            tab,
            focused,
            &self.tab_blocks(tab),
            |b| self.multiexec_member(b),
            |b| self.multiexec_live(b),
        )
    }

    /// The chip "Multi" of block `id`: `None` = no chip (mode off, neither terminal nor RDP block).
    pub(crate) fn multiexec_chip(&self, id: BlockId) -> Option<Chip> {
        let (_, tab) = self.session.locate_block(id)?;
        if !self.multiexec.is_on(tab) || !self.multiexec_member(id) {
            return None;
        }
        Some(if self.multiexec.is_excluded(tab, id) {
            Chip::Off
        } else {
            self.multiexec_wait(id).map_or(Chip::On, Chip::Waiting)
        })
    }

    /// The active tab of the window being drawn if Multiexec can be used there (a block tab, not
    /// the slim window of a detached block).
    pub(crate) fn multiexec_tab(&self) -> Option<TabId> {
        if self.in_detached_window() {
            return None;
        }
        self.tab().filter(|t| t.holds_blocks()).map(|t| t.id)
    }

    /// Multiexec state of tab `tab` of the window being drawn (`None`: the tab cannot use it: no blocks, or a
    /// detached window).
    pub(crate) fn multiexec_state_of(&self, tab: TabId) -> Option<bool> {
        if self.in_detached_window() {
            return None;
        }
        let t = self.session.window(self.win.id)?.tab(tab)?;
        t.holds_blocks().then(|| self.multiexec.is_on(tab))
    }

    /// The rows of the app menu (☰) for the window being drawn, with the Multiexec switch of the active tab.
    pub(crate) fn app_menu_rows(&self) -> Vec<crate::menu::MenuRow> {
        let state = self.multiexec_tab().map(|t| self.multiexec.is_on(t));
        let mut rows = crate::menu::rows(&self.config.keymap, state);
        self.add_saved_rows(&mut rows);
        rows
    }

    /// The rows the open app menu shows: the main rows, or those of its submenu `sub`.
    pub(crate) fn app_menu_rows_in(
        &self,
        sub: Option<crate::menu::Sub>,
    ) -> Vec<crate::menu::MenuRow> {
        match sub {
            None => self.app_menu_rows(),
            Some(sub) => {
                let arrange = self.multiexec_tab().is_some();
                crate::menu::sub_rows(&self.config.keymap, sub, arrange)
            }
        }
    }

    /// "Blöcke automatisch anordnen": arranges the blocks of `tab` for the tile area `area` (see
    /// `tangram_layout::arrange`). Magnify ends, the focus stays; the next frame resizes the blocks.
    pub(crate) fn arrange_tab(&mut self, tab: TabId, area: Rect) {
        if self.multiexec_state_of(tab).is_none() {
            return;
        }
        let size = tangram_layout::Size::new(area.width(), area.height());
        if self.session.auto_arrange_tab(tab, size).is_ok() {
            (self.waker)();
        }
    }

    /// "Multiexec ein/aus" in the context menu of a tab: switches the mode of that tab.
    pub(crate) fn toggle_multiexec_of(&mut self, tab: TabId) {
        if self.multiexec_state_of(tab).is_some() {
            self.multiexec.toggle(tab);
            self.win.text_targets = None;
            (self.waker)();
        }
    }

    /// The active tab of the window being drawn has the mode on.
    pub(crate) fn multiexec_active(&self) -> Option<TabId> {
        self.multiexec_tab().filter(|t| self.multiexec.is_on(*t))
    }

    /// Widget and action "Multiexec on/off": switches the mode of the active tab.
    pub(crate) fn toggle_multiexec(&mut self) {
        if let Some(tab) = self.multiexec_tab() {
            self.multiexec.toggle(tab);
            self.win.text_targets = None;
            (self.waker)();
        }
    }

    /// "End" in the status bar: turns the mode of the active tab off.
    pub(crate) fn end_multiexec(&mut self) {
        if let Some(tab) = self.multiexec_active() {
            self.multiexec.set(tab, false);
            self.win.text_targets = None;
            (self.waker)();
        }
    }

    /// A click on the chip "Multi": excludes block `id` or takes it back in.
    pub(crate) fn toggle_multiexec_block(&mut self, id: BlockId) {
        if let Some((_, tab)) = self.session.locate_block(id) {
            self.multiexec.toggle_excluded(tab, id);
            self.win.text_targets = None;
        }
    }

    /// "Paste to all": the clipboard into the receivers of the active tab, through the paste
    /// protection (one question naming all of them).
    pub(crate) fn paste_to_all(&mut self) {
        let Some(tab) = self.multiexec_active() else {
            return;
        };
        let targets = self.multiexec_receivers(tab);
        if targets.is_empty() {
            return;
        }
        if let Some(text) = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok()) {
            self.request_paste(&targets, text);
        }
    }

    /// Typed text into the terminals and RDP blocks `targets` (each terminal that still runs, each
    /// connected RDP session as Unicode key events).
    pub(crate) fn send_text_to(&self, targets: &[BlockId], text: &str, alt: bool) {
        for id in targets {
            if let Some(t) = self.blocks.get(id).and_then(|b| b.term.as_ref()) {
                if t.is_running() {
                    t.send_text(text, alt);
                }
            } else {
                self.send_rdp(*id, &crate::mxkeys::text_events(text));
            }
        }
    }

    /// Key events into the RDP block `id` if its session is connected; returns whether it was.
    pub(crate) fn send_rdp(&self, id: BlockId, events: &[tangram_rdp::InputEvent]) -> bool {
        let Some(l) = self.rdp.blocks.get(&id).and_then(|r| r.live()) else {
            return false;
        };
        if !matches!(l.state, tangram_rdp::SessionState::Connected(_)) {
            return false;
        }
        if !events.is_empty() {
            l.session.send_input(events);
        }
        true
    }

    /// A key into the terminals and RDP blocks `targets` (each terminal encodes it with its own key
    /// modes; an RDP block gets `rdp`, the key's scancode events, if it has any). Returns whether
    /// the first one took it as a key, and the targets that did not (they get the text that
    /// follows the key).
    pub(crate) fn send_key_to(
        &mut self,
        targets: &[BlockId],
        key: tangram_term::Key,
        mods: tangram_term::Modifiers,
        enter: bool,
        rdp: Option<&[tangram_rdp::InputEvent]>,
    ) -> (bool, Vec<BlockId>) {
        let now = std::time::Instant::now();
        let mut first = false;
        let mut rest = Vec::new();
        for (i, id) in targets.iter().enumerate() {
            if self.rdp.blocks.contains_key(id) {
                // An RDP block: the key's scancodes, or (none) the text that follows.
                let took = rdp.is_some_and(|ev| self.send_rdp(*id, ev));
                if i == 0 {
                    first = took;
                }
                if !took {
                    rest.push(*id);
                }
                continue;
            }
            let Some(b) = self.blocks.get_mut(id) else {
                continue;
            };
            let took = b.term.as_ref().is_some_and(|t| t.send_key(key, mods));
            if took && enter {
                // A program may have been started: look for it shortly (block title).
                b.note_enter(now);
            }
            if i == 0 {
                first = took;
            }
            if !took {
                rest.push(*id);
            }
        }
        (first, rest)
    }

    /// Keys typed in a captured RDP block (queued by the key capture, `mxkeys.rs`) into the
    /// terminals of its tab; the other RDP blocks got them from the capture already.
    pub(crate) fn spread_rdp_keys(&mut self) {
        for (from, k) in crate::mxkeys::take_term_keys() {
            let targets: Vec<BlockId> = self
                .multiexec_targets(from)
                .into_iter()
                .filter(|b| *b != from && !self.rdp.blocks.contains_key(b))
                .collect();
            if targets.is_empty() {
                continue;
            }
            let rest = match k.key {
                Some(key) => self.send_key_to(&targets, key, k.mods, k.enter, None).1,
                None => targets,
            };
            if let Some(text) = &k.text
                && !rest.is_empty()
            {
                self.send_text_to(&rest, text, k.alt);
            }
            if k.enter {
                (self.waker)(); // the next frame schedules the lookup (block title)
            }
        }
    }

    /// Text typed into the RDP block `id` without a key (programs, IME) into the other receivers
    /// of its tab.
    pub(crate) fn spread_rdp_text(&self, id: BlockId, text: &str) {
        let others: Vec<BlockId> = self
            .multiexec_targets(id)
            .into_iter()
            .filter(|b| *b != id)
            .collect();
        self.send_text_to(&others, text, false);
    }

    /// Forgets closed tabs and the exclusions of blocks that left their tab (once per frame).
    pub(crate) fn prune_multiexec(&mut self) {
        if !self.multiexec.any_on() {
            return;
        }
        let session = &self.session;
        self.multiexec
            .prune(|tab| session.tab(tab).map(|t| t.blocks()));
    }
}

/// Why an RDP block with the session state `state` (`None`: no session) takes no spread keys
/// (`None`: it takes them).
fn rdp_wait(state: Option<&tangram_rdp::SessionState>) -> Option<Wait> {
    use tangram_rdp::SessionState as S;
    match state {
        None | Some(S::Disconnected(_)) => Some(Wait::Disconnected),
        Some(S::Connecting | S::LoggingIn) => Some(Wait::Connecting),
        Some(S::AwaitingTrust(_)) => Some(Wait::Question),
        Some(S::Connected(_)) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T1: TabId = TabId(1);
    const T2: TabId = TabId(2);

    fn b(n: u64) -> BlockId {
        BlockId(n)
    }

    fn all(_: BlockId) -> bool {
        true
    }

    #[test]
    fn off_by_default_and_no_participants() {
        let m = Multiexec::default();
        assert!(!m.is_on(T1));
        assert!(!m.any_on());
        assert!(m.participants(T1, &[b(1), b(2)], all).is_empty());
        assert_eq!(m.targets(T1, b(1), &[b(1), b(2)], all, all), vec![b(1)]);
    }

    #[test]
    fn mode_is_per_tab() {
        let mut m = Multiexec::default();
        assert!(m.toggle(T1));
        assert!(m.is_on(T1));
        assert!(!m.is_on(T2));
        assert!(m.participants(T2, &[b(5)], all).is_empty());
        assert!(!m.toggle(T1));
        assert!(!m.any_on());
    }

    #[test]
    fn all_terminals_and_rdp_blocks_take_part_and_other_views_never() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        let terminal = |x: BlockId| x != b(3); // block 3 is a view (files, logs, ...)
        assert_eq!(
            m.participants(T1, &[b(1), b(2), b(3)], terminal),
            vec![b(1), b(2)]
        );
    }

    #[test]
    fn excluded_blocks_do_not_take_part_and_come_back() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        m.toggle_excluded(T1, b(2));
        assert!(m.is_excluded(T1, b(2)));
        assert_eq!(m.participants(T1, &[b(1), b(2)], all), vec![b(1)]);
        m.toggle_excluded(T1, b(2));
        assert!(!m.is_excluded(T1, b(2)));
        assert_eq!(m.participants(T1, &[b(1), b(2)], all), vec![b(1), b(2)]);
    }

    #[test]
    fn excluding_does_nothing_while_off() {
        let mut m = Multiexec::default();
        m.toggle_excluded(T1, b(1));
        assert!(!m.is_on(T1));
        assert!(!m.is_excluded(T1, b(1)));
    }

    #[test]
    fn turning_off_resets_the_exclusions() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        m.toggle_excluded(T1, b(2));
        m.set(T1, false);
        m.set(T1, true);
        assert!(!m.is_excluded(T1, b(2)));
        assert_eq!(m.participants(T1, &[b(1), b(2)], all), vec![b(1), b(2)]);
    }

    #[test]
    fn turning_on_twice_keeps_the_exclusions() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        m.toggle_excluded(T1, b(2));
        m.set(T1, true);
        assert!(m.is_excluded(T1, b(2)));
    }

    #[test]
    fn new_blocks_take_part_at_once() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        m.toggle_excluded(T1, b(1));
        assert_eq!(
            m.participants(T1, &[b(1), b(2), b(9)], all),
            vec![b(2), b(9)]
        );
    }

    #[test]
    fn a_moved_block_follows_the_target_tab() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        m.toggle_excluded(T1, b(2));
        // Block 2 moves from tab 1 (on) to tab 2 (off): it takes no part there.
        let tab1 = vec![b(1)];
        let tab2 = vec![b(2), b(3)];
        let blocks_of = |t: TabId| match t {
            T1 => Some(tab1.clone()),
            T2 => Some(tab2.clone()),
            _ => None,
        };
        m.prune(blocks_of);
        assert!(m.participants(T2, &tab2, all).is_empty());
        // Back in tab 1 it takes part again (the exclusion was for its time there).
        assert_eq!(m.participants(T1, &[b(1), b(2)], all), vec![b(1), b(2)]);
        // Into a tab with the mode on: it takes part there.
        m.set(T2, true);
        assert_eq!(m.participants(T2, &tab2, all), vec![b(2), b(3)]);
    }

    #[test]
    fn closed_tabs_are_forgotten() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        m.set(T2, true);
        m.prune(|t| (t == T2).then(Vec::new));
        assert!(!m.is_on(T1));
        assert!(m.is_on(T2));
    }

    #[test]
    fn keys_spread_only_from_a_participant() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        let blocks = [b(1), b(2), b(3)];
        assert_eq!(
            m.targets(T1, b(2), &blocks, all, all),
            vec![b(2), b(1), b(3)]
        );
        m.toggle_excluded(T1, b(2));
        // The focused block is excluded: its keys stay there.
        assert_eq!(m.targets(T1, b(2), &blocks, all, all), vec![b(2)]);
        // From a participant: the excluded block gets nothing.
        assert_eq!(m.targets(T1, b(1), &blocks, all, all), vec![b(1), b(3)]);
        // A view never spreads.
        let terminal = |x: BlockId| x != b(3);
        assert_eq!(m.targets(T1, b(3), &blocks, terminal, all), vec![b(3)]);
    }

    #[test]
    fn blocks_that_do_not_run_get_no_spread_keys() {
        let mut m = Multiexec::default();
        m.set(T1, true);
        let blocks = [b(1), b(2), b(3)];
        // Block 2 ended (Enter restarts it), block 3 waits for a password.
        let live = |x: BlockId| x == b(1);
        assert_eq!(m.targets(T1, b(1), &blocks, all, live), vec![b(1)]);
        // Focused on a block that does not run (Enter restarts it): nothing spreads from there.
        assert_eq!(m.targets(T1, b(2), &blocks, all, live), vec![b(2)]);
    }

    #[test]
    fn a_waiting_participant_is_marked_but_still_takes_part() {
        use tangram_i18n::Lang;
        let w = Chip::Waiting(Wait::Connecting);
        assert!(Chip::On.takes_part() && w.takes_part() && !Chip::Off.takes_part());
        assert_eq!(w.text().resolve_in(Lang::De), "Multi · wartet");
        assert_eq!(Chip::Off.text().resolve_in(Lang::En), "Multi");
        // Each reason has its own tooltip.
        let tips: BTreeSet<String> = [
            Wait::Ended,
            Wait::Connecting,
            Wait::Disconnected,
            Wait::Question,
        ]
        .into_iter()
        .map(|w| w.tip().resolve_in(Lang::De))
        .collect();
        assert_eq!(tips.len(), 4);
        // Muted: not the filled chip of an active participant, but the Multiexec border.
        let (on, wait, off) = (
            chip_colors(Chip::On),
            chip_colors(w),
            chip_colors(Chip::Off),
        );
        assert_ne!(wait.fill, on.fill);
        assert_eq!(wait.border, on.border);
        assert_ne!(wait.border, off.border);
    }

    #[test]
    fn the_count_names_the_active_ones_only_when_some_wait() {
        use tangram_i18n::Lang;
        assert_eq!(
            t::multiexec::count(4).resolve_in(Lang::De),
            "Multiexec: 4 Blöcke"
        );
        assert_eq!(
            t::multiexec::count_active(4, 3).resolve_in(Lang::De),
            "Multiexec: 3 von 4 Blöcken"
        );
        assert_eq!(
            t::multiexec::count_active(1, 0).resolve_in(Lang::En),
            "Multiexec: 0 of 1 block"
        );
    }
    #[test]
    fn an_rdp_block_takes_keys_only_while_connected() {
        use tangram_rdp::{DisconnectReason, SessionState as S};
        assert_eq!(rdp_wait(None), Some(Wait::Disconnected));
        assert_eq!(rdp_wait(Some(&S::Connecting)), Some(Wait::Connecting));
        assert_eq!(rdp_wait(Some(&S::LoggingIn)), Some(Wait::Connecting));
        assert_eq!(
            rdp_wait(Some(&S::Disconnected(DisconnectReason::UserRequested))),
            Some(Wait::Disconnected)
        );
        let up = S::Connected(tangram_rdp::ConnectedInfo {
            fingerprint: tangram_rdp::Fingerprint([0; 32]),
            protocol: String::new(),
            width: 800,
            height: 600,
            setup_time: std::time::Duration::ZERO,
        });
        assert_eq!(rdp_wait(Some(&up)), None);
    }
}
