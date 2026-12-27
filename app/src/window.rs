//! One window: its own state ([`WinState`]) and its frame (tab bar, blocks, overlays, dialogs).
//!
//! Each session window is an egui immediate viewport. Keyboard and mouse events arrive per
//! viewport, so input only reaches the window that has the focus.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Id, Pos2, Rect, Stroke, StrokeKind, Vec2, ViewportBuilder, ViewportId, pos2, vec2,
};
use tangram_config::{APP_NAME, PRODUCT_NAME};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::UiText;
use tangram_layout::{BlockId, TabId, WindowId};
use tangram_term::CellPos;

use crate::actions::ChordState;
use crate::app::{GAP, GAP_COLOR, TangramApp};
use crate::closing::{CloseTarget, Confirm};
use crate::dialog_keys::KeyHint;
use crate::dnd::HitInfo;
use crate::glass;
use crate::input::Capture;
use crate::menu::Menu;
use crate::picker::ConnPicker;
use crate::search::SearchBar;
use crate::statusbar::STATUS_H;
use crate::tabbar::TABBAR_H;
use crate::tiles::{BlockGeom, HeaderCmd};
use crate::view::ui::ACCENT;

/// A tab name being edited in the tab bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rename {
    pub tab: TabId,
    pub text: String,
    /// Keyboard focus was given to the edit field.
    pub focused: bool,
}

impl Rename {
    pub fn new(tab: TabId, name: &str) -> Self {
        Self {
            tab,
            text: name.to_owned(),
            focused: false,
        }
    }
}

/// "Disconnect all blocks of this connection?" (several blocks use it), or, with `open_many`, "Open all of these
/// connections at once?" (many matches of the picker).
pub(crate) struct DisconnectConfirm {
    /// The connections to close (one, or all of them).
    pub keys: Vec<tangram_ssh::ConnectionKey>,
    /// Set: the question is about opening these connections (the tab is asked next), `keys` is empty.
    pub open_many: Option<Vec<crate::connview::Target>>,
    pub text: Text,
    /// Drawn once: the Enter that chose the menu entry must not answer the question.
    pub seen: bool,
}

/// State of one window (everything that is not shared between windows).
pub(crate) struct WinState {
    pub id: WindowId,
    pub viewport: ViewportId,
    /// Size and position the window is created with.
    initial_size: Vec2,
    initial_pos: Option<Pos2>,
    /// Created maximized (restored window).
    pub initial_maximized: bool,
    pub chord: ChordState,
    /// The key press was handled: drop the text event that follows it.
    pub suppress_text: bool,
    /// When keys were pressed in this window (for the guard of the trust dialogs).
    pub key_clock: crate::trustguard::KeyClock,
    /// Timing of the key press being handled.
    pub key_timing: crate::trustguard::KeyTiming,
    /// Multiexec: the terminals that did not take the last key press as a key of their own
    /// (their key modes differ) and get the text that follows it; `None` after other keys.
    pub text_targets: Option<Vec<BlockId>>,
    /// Alt was held on the last key press (its text gets an ESC prefix).
    pub text_alt: bool,
    /// The field the connection list took the keyboard from, to give it back after Esc.
    pub picker_focus_return: Option<egui::Id>,
    /// An egui input field or drop-down has the keyboard in this frame (`inputs::field_focus`):
    /// it gets the typed text and the editing keys itself.
    pub field_focus: bool,
    /// An input field had the keyboard at the end of the last frame (egui drops it on Esc before
    /// the app sees the key; `inputs::esc_leaves_field`).
    pub field_prev: bool,
    /// An egui list or menu is open in this frame: Enter and Esc are for it.
    pub popup_open: bool,
    pub capture: Option<Capture>,
    pub last_click: Option<(Instant, BlockId, CellPos, u8)>,
    /// The window has the keyboard focus.
    pub focused: bool,
    pub minimized: bool,
    /// The window is maximized (since the last frame).
    pub maximized: bool,
    /// Pointer position of the last frame (for wheel events).
    pub pointer: Option<Pos2>,
    /// Areas drawn over the blocks last frame (notices); clicks there do not reach a block.
    pub overlays: Vec<Rect>,
    /// The pointer is over the text of a terminal block this frame: it gets the text cursor at the end of
    /// the frame, unless a menu or popup lies over that place.
    pub text_cursor_wanted: bool,
    pub rename: Option<Rename>,
    /// Open symbol picker of a tab (context menu "Symbol …").
    pub icon_pick: Option<crate::tabstyle::IconPick>,
    /// "Really close?" question shown in this window.
    pub confirm: Option<Confirm>,
    /// "Really disconnect?" question shown in this window.
    pub disconnect: Option<DisconnectConfirm>,
    /// "Dauerhafte Sitzung ein/aus?".
    pub durable_toggle: Option<crate::durable_ui::ToggleAsk>,
    /// Blocks to open or restart for the durable dialogs (needs this frame's sizes).
    pub durable_pending: Vec<crate::durable_ui::DurableAction>,
    /// Open connection picker (`block:shell`) in this window.
    pub picker: Option<ConnPicker>,
    /// Open search bar (`term:find`) in this window.
    pub search: Option<SearchBar>,
    /// Open app menu (hamburger button) in this window.
    pub menu: Option<Menu>,
    /// The open menu belongs to this block (connection menu, block menu, context menu of a
    /// view), below this rectangle; its rows are `menu_rows`.
    pub menu_block: Option<(BlockId, Rect)>,
    /// "Andocken" chosen in a block menu: the frame loop docks this block.
    pub dock_request: Option<BlockId>,
    /// The chip "+N" whose list of hidden header chips was opened last (a chosen chip opens its menu there).
    pub overflow_anchor: Option<Rect>,
    pub menu_rows: Vec<crate::menu::MenuRow>,
    /// Open menu of the status bar (connections) in this window, and the bar button it hangs
    /// from (last frame).
    pub status_popup: bool,
    pub status_button: Option<Rect>,
    /// The "About" dialog is shown.
    pub about: bool,
    /// The dialogs of saved workspaces and tabs (`saved.rs`).
    pub saved: crate::saved::SavedUi,
    /// The "About" dialog was drawn once (the key that opened it must not close it).
    pub about_seen: bool,
    /// The parsed third-party notices of the "About" dialog (built when first needed, dropped on close).
    pub about_doc: Option<crate::about_doc::AboutDoc>,
    /// Toggle full screen in this frame (`window:fullscreen`).
    pub fullscreen_toggle: bool,
    /// Full screen of an RDP block of this window (`rdpfull.rs`); never saved.
    pub rdp_full: Option<crate::rdpfull::RdpFull>,
    /// Enter or leave the RDP full screen at the start of the next frame.
    pub rdp_full_cmd: Option<crate::rdpfull::FullCmd>,
    /// Ctrl+wheel notches not yet applied as block zoom steps.
    pub zoom_wheel: f32,
    /// Horizontal scroll of the tab bar (when the tabs do not fit).
    pub tab_scroll: f32,
    /// Scroll the tab bar so that the active tab is visible.
    pub scroll_to_active: bool,
    /// Content rectangle on the screen (points) and points-per-pixel, last frame.
    pub screen: Option<Rect>,
    /// Outer rectangle (with the frame) on the screen, points; new windows cascade from it.
    pub outer: Option<Rect>,
    /// The window's own area (points, from its top-left), last frame. Also known where the
    /// position on the screen is not (Wayland): a drag released outside it leaves the window.
    pub content: Rect,
    /// Press (egui press start time) whose header drag handed the move of this window to the
    /// desktop (Wayland, [`crate::undock::header_drag`]); its drag must not do it again.
    pub desktop_move_press: Option<f64>,
    /// When the window last had the keyboard focus (overlapping windows: the most recent
    /// one is assumed to be on top).
    pub focus_time: Option<Instant>,
    /// The primary button was pressed while the window had no keyboard focus (on Windows a press
    /// on a block header or tab leaves the window inactive, dragsource.rs): released without a
    /// drag out of it, the window is activated then.
    pub activate_on_release: bool,
    /// A drag of the press still held was cancelled (Esc): the press starts none again. The
    /// source window's egui does not see an Esc pressed in another window and keeps reporting
    /// the header drag.
    pub drag_cancelled: bool,
    pub ppp: f32,
    /// Layout of the last frame (for drag & drop from any window).
    pub hit: HitInfo,
    /// The last active tab with blocks (new blocks go there while the settings tab is
    /// active, `opening.rs`).
    pub last_blocks_tab: Option<tangram_layout::TabId>,
    /// Tabs picked with Ctrl+click in the tab bar (`tabsel.rs`); never saved.
    pub tab_selection: crate::tabsel::TabSelection,
    /// Blocks to open in this window's next frame (`tangram view`, a detached window).
    pub pending_open: Vec<crate::opentabs::OpenJob>,
    /// Blocks to open in this window's next frame next to the active block without the rule "in tabs" (the user chose the
    /// tab, `opening.rs`).
    pub pending_place: Vec<tangram_layout::BlockSpec>,
    /// File blocks to open in this window's next frame as a tab of a file block of their connection, if there is one
    /// (`tt edit`, `tangram view`; `editblock.rs`).
    pub pending_route: Vec<tangram_layout::BlockSpec>,
    /// The question in which tab a new block opens (`opening.rs`).
    pub open_choice: Option<crate::opentabs::OpenChoice>,
    /// Bring the window to the front in its next frame.
    pub bring_to_front: bool,
    /// Whether the sidebar of this window shows labels this frame (the setting, but off in a
    /// narrow window) and the width of its bar (`sidebar.rs`).
    pub sidebar_labels: bool,
    pub sidebar_w: f32,
}

impl Default for WinState {
    fn default() -> Self {
        Self::new(WindowId(0), vec2(800.0, 600.0), None)
    }
}

impl WinState {
    pub fn new(id: WindowId, size: Vec2, pos: Option<Pos2>) -> Self {
        Self {
            id,
            viewport: ViewportId::from_hash_of(("tangram-window", id.0)),
            initial_size: size,
            // A title bar outside every monitor cannot be grabbed: bring it back (onscreen.rs).
            initial_pos: pos.map(|p| crate::onscreen::fit_window_pos(p, size)),
            initial_maximized: false,
            chord: ChordState::default(),
            suppress_text: false,
            key_clock: Default::default(),
            key_timing: Default::default(),
            text_targets: None,
            text_alt: false,
            picker_focus_return: None,
            field_focus: false,
            field_prev: false,
            popup_open: false,
            capture: None,
            last_click: None,
            focused: false,
            minimized: false,
            maximized: false,
            pointer: None,
            overlays: Vec::new(),
            text_cursor_wanted: false,
            rename: None,
            icon_pick: None,
            confirm: None,
            disconnect: None,
            durable_toggle: None,
            durable_pending: Vec::new(),
            picker: None,
            search: None,
            menu: None,
            menu_block: None,
            dock_request: None,
            overflow_anchor: None,
            menu_rows: Vec::new(),
            status_popup: false,
            status_button: None,
            about: false,
            saved: Default::default(),
            about_seen: false,
            about_doc: None,
            fullscreen_toggle: false,
            rdp_full: None,
            rdp_full_cmd: None,
            zoom_wheel: 0.0,
            tab_scroll: 0.0,
            scroll_to_active: true,
            screen: None,
            outer: None,
            content: Rect::NOTHING,
            desktop_move_press: None,
            focus_time: None,
            activate_on_release: false,
            drag_cancelled: false,
            ppp: 1.0,
            hit: HitInfo::default(),
            last_blocks_tab: None,
            tab_selection: crate::tabsel::TabSelection::default(),
            pending_open: Vec::new(),
            pending_place: Vec::new(),
            pending_route: Vec::new(),
            open_choice: None,
            bring_to_front: false,
            sidebar_labels: false,
            sidebar_w: crate::sidebar::ICON_BAR_W,
        }
    }

    /// The viewport description; egui applies only what changed since the last frame (the
    /// title), size and position only at creation. No system title bar: the tab bar is the
    /// title bar (frame.rs); the title still names the window in the taskbar.
    pub fn builder(&self, title: String) -> ViewportBuilder {
        // The title is data: the program's name and the name of the tab or block.
        let mut b = tangram_i18n_egui::with_title(ViewportBuilder::default(), Text::data(title))
            .with_app_id(APP_NAME)
            .with_decorations(false)
            .with_inner_size(self.initial_size)
            .with_min_inner_size(MIN_INNER_SIZE)
            // A translucent background needs a transparent window (glass.rs); only when
            // transparency was on at start.
            .with_transparent(crate::glass::enabled());
        if let Some(icon) = crate::logo::window_icon() {
            b = b.with_icon(icon);
        }
        // Wayland: the desktop places every window (no position is set there).
        if let Some(p) = self.initial_pos.filter(|_| crate::winsys::has_positions()) {
            b = b.with_position(p);
        }
        if self.initial_maximized {
            b = b.with_maximized(true);
        }
        // Never larger than the GPU can draw (on Windows the window guard does this).
        #[cfg(not(windows))]
        {
            let max = crate::winguard::max_inner_size(self.ppp);
            b = b
                .with_min_inner_size(min_for_max(MIN_INNER_SIZE, max))
                .with_max_inner_size(max);
        }
        b
    }

    /// The rectangle whose corner a position given to the system places ([`placed_rect`]).
    pub fn placed(&self) -> Option<Rect> {
        placed_rect(self.outer, self.screen)
    }

    /// Window coordinates (points) → screen pixels.
    pub fn local_to_screen(&self, pos: Pos2) -> Option<Pos2> {
        let r = self.screen?;
        Some(((r.min.to_vec2() + pos.to_vec2()) * self.ppp).to_pos2())
    }

    /// Screen pixels → window coordinates (points).
    pub fn screen_to_local(&self, screen: Pos2) -> Option<Pos2> {
        let r = self.screen?;
        if self.ppp <= 0.0 {
            return None;
        }
        Some((screen.to_vec2() / self.ppp - r.min.to_vec2()).to_pos2())
    }
}

/// The rectangle of a window whose top-left corner is its position for the system: the outer
/// one, but the inner one on X11. There winit creates and moves the X window itself to the given
/// position (only a few window managers get the frame added), yet reports the outer position
/// with the window manager's frame. Our windows have no frame of their own, so on most window
/// managers both are the same; where one is added anyway (WSLg) the outer position made every
/// restart and every move shift the window by the frame.
pub(crate) fn placed_rect(outer: Option<Rect>, inner: Option<Rect>) -> Option<Rect> {
    if crate::winsys::is_x11() {
        inner
    } else {
        outer
    }
}

/// Where the parts of a window are: the tab bar over the full width; below it the sidebar
/// down to the bottom edge; the status bar only under the blocks (it ends at the sidebar).
/// Returns `(tab bar, status bar, block area, sidebar)`.
pub(crate) fn window_rects(
    full: Rect,
    sidebar: impl FnOnce(Rect) -> (Rect, Option<Rect>),
) -> (Rect, Rect, Rect, Option<Rect>) {
    let bar = Rect::from_min_max(full.min, pos2(full.max.x, full.min.y + TABBAR_H));
    let below = Rect::from_min_max(pos2(full.min.x, bar.max.y), full.max);
    let (main, side) = sidebar(below);
    let status = Rect::from_min_max(
        pos2(main.min.x, (main.max.y - STATUS_H).max(main.min.y)),
        main.max,
    );
    let area = Rect::from_min_max(main.min, pos2(main.max.x, status.min.y)).shrink(GAP);
    (bar, status, area, side)
}

/// The key that answers a yes/no question over the window (disconnect, open all) with "yes", and the key that
/// answers "no". The key handling and [`question_hints`] both read them.
const QUESTION_YES: egui::Key = egui::Key::Enter;
const QUESTION_NO: egui::Key = egui::Key::Escape;

/// The hints beside the buttons of a yes/no question: Enter does `ok`, Esc cancels.
fn question_hints(ok: Text) -> Vec<KeyHint> {
    vec![
        KeyHint::new(QUESTION_YES, ok),
        KeyHint::new(QUESTION_NO, t::window::cancel()),
    ]
}

impl TangramApp {
    /// A click next to a magnified block (on the blurred others) ends magnify.
    fn restore_on_backdrop_click(&mut self, ctx: &egui::Context, area: Rect, geoms: &[BlockGeom]) {
        let Some(mg) = geoms.iter().find(|g| g.magnified) else {
            return;
        };
        let clicked_at = ctx.input(|i| {
            i.pointer
                .primary_clicked()
                .then(|| i.pointer.interact_pos())
                .flatten()
        });
        if let Some(p) = clicked_at
            && area.contains(p)
            && !mg.rect.contains(p)
            && let Some(t) = self.tab_mut()
        {
            t.magnified = None;
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// [`window_rects`] with this window's sidebar settings.
    pub(crate) fn window_layout(&self, full: Rect) -> (Rect, Rect, Rect, Option<Rect>) {
        window_rects(full, |below| self.split_sidebar(below))
    }

    pub(crate) fn window_title(&self, id: WindowId) -> String {
        if self.window_is_detached(id) {
            // The slim window of a detached block is named after the block.
            let block = self
                .session
                .window(id)
                .and_then(|w| w.active())
                .and_then(|t| t.blocks().first().copied());
            return match block.map(|b| self.block_title(b)) {
                Some(t) if !t.is_empty() => format!("{PRODUCT_NAME} – {t}"),
                _ => PRODUCT_NAME.to_owned(),
            };
        }
        match self.session.window(id).and_then(|w| w.active()) {
            Some(t) if !t.name.is_empty() => format!("{PRODUCT_NAME} – {}", t.name),
            _ => PRODUCT_NAME.to_owned(),
        }
    }

    /// One frame of the window in `self.win`.
    pub(crate) fn window_frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let ppp = ctx.pixels_per_point();
        let (close_requested, focused, minimized, maximized, inner, outer, native_ppp) =
            ctx.input(|i| {
                let v = i.viewport();
                (
                    v.close_requested(),
                    i.focused,
                    v.minimized.unwrap_or(false),
                    v.maximized.unwrap_or(false),
                    v.inner_rect,
                    v.outer_rect,
                    v.native_pixels_per_point,
                )
            });
        // Linux: the scale for judging positions of new windows (onscreen.rs).
        crate::onscreen::note_scale(native_ppp);
        // A detached window moved by its header follows the pointer only once egui rules out a
        // click of the press (moved too far or held too long; it stays ruled out).
        if let Some(mv) = self
            .drag
            .as_mut()
            .filter(|d| d.source == self.win.id)
            .and_then(|d| d.window_move.as_mut())
        {
            mv.click_possible &= ctx.input(|i| i.pointer.could_any_button_be_click());
        }
        // Remember where the window is (saved with the session, persist.rs).
        // Wayland tells no positions: size and maximized state only.
        let content = (!crate::winsys::has_positions()).then(|| ctx.content_rect().size());
        let saved_pos = placed_rect(outer, inner);
        // The full screen of an RDP block is not the window's size.
        if self.win.rdp_full.is_none()
            && let Some(w) = self.session.window_mut(self.win.id)
        {
            let b = match content {
                None => crate::persist::bounds_from(
                    w.bounds, saved_pos, inner, ppp, maximized, minimized,
                ),
                Some(size) => crate::persist::bounds_without_position(
                    w.bounds,
                    Some(size),
                    ppp,
                    maximized,
                    minimized,
                ),
            };
            if b != w.bounds {
                w.bounds = b;
            }
        }
        self.win.focused = focused;
        if focused {
            self.win.focus_time = Some(now);
            self.note_focus();
        }
        self.win.minimized = minimized;
        self.win.maximized = maximized;
        self.win.screen = inner;
        self.win.outer = outer;
        self.win.content = ctx.content_rect();
        self.win.ppp = ppp;
        if self.win.chord.expire(now) {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        // A rename of a tab that left this window ends.
        if let Some(r) = &self.win.rename
            && self.session.window_of_tab(r.tab) != Some(self.win.id)
        {
            self.win.rename = None;
        }

        let full = ui.max_rect();
        // The full screen of an RDP block (rdpfull.rs) shows only that block, without its header.
        let rdp_full = self.rdp_full_frame(&ctx);
        // The slim window of a detached block shows only the block.
        let detached = self.in_detached_window();
        self.measure_sidebar(ui.painter(), full.width());
        let (bar, status_bar, area, sidebar_rect) = if rdp_full.is_some() {
            (Rect::NOTHING, Rect::NOTHING, full, None)
        } else if detached {
            (Rect::NOTHING, Rect::NOTHING, full.shrink(GAP), None)
        } else {
            self.window_layout(full)
        };
        let m = self.metrics(&ctx);
        self.handle_keyboard(&ctx, area, &m, now);
        if self.session.window(self.win.id).is_none() {
            return; // closed by a shortcut
        }
        // Tab and the arrow keys belong to the terminal or view, not to egui's focus chain.
        self.guard_egui_navigation(&ctx);
        // Keyboard actions may have changed the zoom.
        let m = self.metrics(&ctx);
        // The views read the wheel themselves: not under overlays (inputs::view_wheel).
        crate::inputs::set_wheel_covers(&ctx, self.win.overlays.clone());

        // The window base (gap colour) goes under everything; its shape is known once the
        // blocks are laid out (a translucent base leaves out bars and blocks, glass.rs).
        let base_slot = ui.painter().add(egui::Shape::Noop);
        let mut wait: Option<Duration> = None;
        let tab_cmds = if detached || rdp_full.is_some() {
            self.win.hit.bar = Rect::NOTHING;
            self.win.hit.tabs.clear();
            self.win.hit.plus = Rect::NOTHING;
            Vec::new()
        } else {
            self.tab_bar(ui, bar)
        };

        let geoms = match rdp_full {
            Some(id) => vec![self.full_screen_geom(&ctx, id, full, ppp)],
            None => {
                self.dividers(ui, area, &m);
                self.geometry(&ctx, area, ppp)
            }
        };
        let mut holes: Vec<glass::Hole> = [Some(bar), Some(status_bar), sidebar_rect]
            .into_iter()
            .flatten()
            .filter(|r| r.is_positive())
            .map(|rect| glass::Hole { rect, radius: 0.0 })
            .collect();
        if self.settings_tab_active() {
            // The settings page paints its own translucent parts (settings/mod.rs).
            holes.push(glass::Hole {
                rect: area,
                radius: crate::style::RADIUS,
            });
        } else {
            holes.extend(geoms.iter().map(|g| glass::Hole {
                rect: g.rect,
                radius: crate::style::RADIUS,
            }));
        }
        ui.painter().set(
            base_slot,
            glass::base_shape(full, GAP_COLOR.c(), &holes, ppp),
        );
        if self.win.confirm.is_none()
            && self.win.disconnect.is_none()
            && self.win.durable_toggle.is_none()
            && self.win.menu.is_none()
            && !self.win.status_popup
            && !self.win.about
            && !self.win.saved.is_open()
            && !self.paste_ask_open()
            // Any other modal dialog (egui::Modal) takes the mouse as well.
            && ctx.memory(|m| m.top_modal_layer()).is_none()
        {
            self.handle_mouse(&ctx, &geoms, &m, now);
            self.restore_on_backdrop_click(&ctx, area, &geoms);
        }
        if let Some(w) = self.update_search(&geoms, now) {
            wait = Some(wait.map_or(w, |x| x.min(w)));
        }

        let mut cmds = Vec::new();
        if self.settings_tab_active() {
            self.settings_frame(ui, area);
        } else if geoms.is_empty()
            && let Some(action) = self.paint_empty(ui, area)
        {
            self.run_action(action, area, &m, ppp);
        }
        // A magnified block floats over the others, which are blurred.
        let magnified = geoms.iter().find(|g| g.magnified).copied();
        match magnified {
            Some(mg) if !self.settings_tab_active() => {
                let behind = self.backdrop_geometry(&ctx, area, ppp);
                self.paint_magnify_backdrop(ui, area, &behind, &mg, ppp);
            }
            _ => self.backdrop.release_window(self.win.id.0),
        }
        let focused_block = self.focused();
        for g in &geoms {
            let is_focused = focused_block == Some(g.id);
            if !g.full_screen {
                self.header(ui, g, is_focused, &mut cmds);
            }
            let body_wait = if self.is_view_block(g.id) {
                self.view_body(ui, g, is_focused, now)
            } else {
                self.body(ui, g, &g.m, ppp, is_focused, now)
            };
            if let Some(w) = body_wait {
                wait = Some(wait.map_or(w, |x| x.min(w)));
            }
            if g.full_screen {
                continue; // no frames over the full screen
            }
            // Multiexec: a frame in its own colour around every participant; the focus
            // frame lies inside it.
            let chip = self.multiexec_chip(g.id);
            let multi = chip.is_some_and(crate::multiexec::Chip::takes_part);
            match chip {
                Some(crate::multiexec::Chip::On) => {
                    ui.painter().rect_stroke(
                        g.rect,
                        crate::style::round(crate::style::RADIUS),
                        Stroke::new(crate::multiexec::FRAME_WIDTH, crate::multiexec::COLOR),
                        StrokeKind::Inside,
                    );
                }
                // Waiting (not running, connecting, question): dashed.
                Some(crate::multiexec::Chip::Waiting(_)) => {
                    crate::multiexec::paint_dashed_frame(ui.painter(), g.rect);
                }
                _ => {}
            }
            if is_focused {
                let r = if multi {
                    g.rect.shrink(crate::multiexec::FRAME_WIDTH)
                } else {
                    g.rect
                };
                ui.painter().rect_stroke(
                    r,
                    crate::style::round(crate::style::RADIUS),
                    Stroke::new(1.5, ACCENT),
                    StrokeKind::Inside,
                );
            }
        }
        // Layout for drag & drop (this and other windows use it).
        self.win.hit.area = area;
        self.win.hit.tab = self.tab_id();
        self.win.hit.settings_tab = self
            .session
            .window(self.win.id)
            .and_then(|w| w.settings_tab());
        // Nothing can be dropped onto a block in full screen.
        self.win.hit.blocks = if rdp_full.is_some() {
            Vec::new()
        } else {
            geoms.iter().map(|g| (g.id, g.rect)).collect()
        };
        self.win.hit.detached = detached;
        self.win.hit.edge_strip = crate::dnd::EDGE_STRIP;

        // Block numbers while the modifiers of the focus-by-number shortcuts are held; only
        // numbers whose shortcut is actually assigned (crate::keys::overlay_numbers).
        if rdp_full.is_none() {
            let held = ctx.input(|i| tangram_config::Modifiers {
                ctrl: i.modifiers.ctrl,
                alt: i.modifiers.alt,
                shift: i.modifiers.shift,
                meta: false,
            });
            let shown = crate::keys::overlay_numbers(&self.config.keymap, held);
            if !shown.is_empty() {
                self.paint_numbers(ui, &geoms, &shown);
            }
        }
        self.paint_chord_hint(ui, area);
        self.paint_notices(ui, area);
        // Search bar and shell picker over their block (crate::search, crate::picker).
        let mut overlays = Vec::new();
        self.paint_search(ui, &geoms, area, &mut overlays);
        // The helper's question in SSH blocks.
        self.paint_helper_offers(ui, &geoms, &mut overlays);
        // Durable blocks that are not attached, and the question at a new shell.
        self.paint_durable_bars(ui, &geoms, &mut overlays);
        self.paint_durable_asks(ui, &geoms, &mut overlays);
        self.paint_durable_picks(ui, &geoms, &mut overlays);
        // Terminals as another user that wait for the user.
        self.paint_run_as_bars(ui, &geoms, &mut overlays);
        if rdp_full.is_some()
            && let Some(w) = self.paint_rdp_full_bar(ui, full, now, &mut overlays)
        {
            wait = Some(wait.map_or(w, |x| x.min(w)));
        }
        self.paint_picker(ui, area, &m, ppp, &mut overlays);
        self.paint_dialogs(ui, &geoms, area, &m, ppp, &mut overlays);
        // The question in which tab a new block opens (over everything in the tile area).
        self.paint_open_choice(ui, area, &m, ppp, &mut overlays);
        self.win.overlays.extend(overlays);
        if let Some(w) = self.drag_hover_tabs(now) {
            wait = Some(wait.map_or(w, |x| x.min(w)));
        }
        self.paint_drag(ui);
        if let Some(sb) = sidebar_rect
            && let Some(cmd) = self.paint_sidebar(ui, sb)
        {
            self.run_sidebar(cmd, area, &m, ppp);
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        // Status bar (connections) and its menu.
        if !detached && rdp_full.is_none() {
            let open_rows = self.open_rows();
            self.paint_statusbar(ui, status_bar, &open_rows);
            if let Some(w) = self.paint_status_popup(ui, status_bar, area, now) {
                wait = Some(wait.map_or(w, |x| x.min(w)));
            }
        }
        // The app menu is painted after the status bar so that it lies over it.
        if let Some(cmd) = self.paint_menu(ui, bar, full) {
            self.run_menu(cmd, area, &m, ppp);
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        if let Some(id) = self.win.dock_request.take() {
            self.dock(&ctx, id);
        }
        self.run_conn_cmds(&ctx, area, &m, ppp);
        self.run_view_actions(area, &m, ppp);
        self.run_pending_open(&ctx, area, &m, ppp);
        if let Some(t) = self.tab().filter(|t| t.holds_blocks()) {
            self.win.last_blocks_tab = Some(t.id);
        }
        // A shortcut or menu entry asked for the RDP full screen: the next frame starts or ends it.
        if self.win.rdp_full_cmd.is_some() {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        if std::mem::take(&mut self.win.fullscreen_toggle) {
            let now_full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!now_full));
        }
        self.about_dialog(&ctx);
        self.confirm_dialog(&ctx);
        self.saved_dialogs(&ctx, area, &m, ppp);
        self.icon_pick_dialog(&ctx);
        self.disconnect_dialog(&ctx);
        self.durable_dialogs(&ctx);
        // Last: the paste question lies over everything.
        self.paste_dialog(&ctx);
        crate::style::paint_text_edit_focus(&ctx);
        self.finish_cursor(&ctx);
        // Text copied in an egui field goes to the system clipboard.
        if let (Some(t), Some(cb)) = (crate::inputs::clipboard_out(&ctx), self.clipboard.as_mut()) {
            let _ = cb.set_text(t);
        }

        self.apply_net_answers(&m, ppp, area);
        self.apply_durable_actions(&m, ppp, area);
        for cmd in cmds {
            match cmd {
                HeaderCmd::Split(id, dir) => self.split(Some(id), dir, area, &m, ppp),
                HeaderCmd::Close(id) => self.close_block(id),
                HeaderCmd::Magnify(id) => {
                    if let Some(t) = self.tab_mut() {
                        if t.magnified == Some(id) {
                            t.magnified = None;
                        } else {
                            let _ = t.set_magnified(Some(id));
                        }
                    }
                }
                HeaderCmd::Restart(id) => self.restart_block(id, &m, ppp, area),
                HeaderCmd::StartDrag(id, pos) => self.header_drag(&ctx, id, pos),
                HeaderCmd::ConnMenu(id, button) => {
                    if let Some(t) = self.tab_mut() {
                        let _ = t.focus(id);
                    }
                    let rows = crate::menu::conn_rows(&self.config.keymap);
                    self.win.menu = Some(Menu::new(&rows));
                    self.win.menu_block = Some((id, button));
                    self.win.menu_rows = rows;
                }
                HeaderCmd::BlockMenu(id, button) => {
                    if let Some(t) = self.tab_mut() {
                        let _ = t.focus(id);
                    }
                    let rows = self.block_menu_rows(id);
                    self.win.menu = Some(Menu::new(&rows));
                    self.win.menu_block = Some((id, button));
                    self.win.menu_rows = rows;
                }
                HeaderCmd::ChipMenu(id, button, kind) => self.open_chip_menu(id, button, kind),
                HeaderCmd::MoreMenu(id, button) => {
                    if let Some(t) = self.tab_mut() {
                        let _ = t.focus(id);
                    }
                    let rows = self.more_menu_rows(id);
                    if !rows.is_empty() {
                        self.win.menu = Some(Menu::new(&rows));
                        self.win.menu_block = Some((id, button));
                        self.win.menu_rows = rows;
                    }
                }
                HeaderCmd::OverflowMenu(id, button) => {
                    if let Some(t) = self.tab_mut() {
                        let _ = t.focus(id);
                    }
                    let hidden: Vec<crate::tiles::HiddenChip> = ctx
                        .data(|d| d.get_temp(crate::tiles::hidden_key(id)))
                        .unwrap_or_default();
                    let rows = crate::tiles::overflow_rows(id, &hidden);
                    if !rows.is_empty() {
                        self.win.menu = Some(Menu::new(&rows));
                        self.win.menu_block = Some((id, button));
                        self.win.menu_rows = rows;
                        self.win.overflow_anchor = Some(button);
                    }
                }
                HeaderCmd::Back(id) => self.view_back(id),
                HeaderCmd::ViewItem(id, item) => self.view_menu_item(id, item),
                HeaderCmd::Multiexec(id) => self.toggle_multiexec_block(id),
                HeaderCmd::ZoomReset(id) => self.reset_block_zoom(id),
                HeaderCmd::Detach(id) => self.detach_in_place(id),
                HeaderCmd::Dock(id) => self.dock(&ctx, id),
                HeaderCmd::ToggleMaximize => {
                    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
                HeaderCmd::Minimize => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true))
                }
            }
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        if !tab_cmds.is_empty() {
            self.apply_tab_cmds(tab_cmds, area);
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        // The drag ends when the button is up (also if the release was not seen).
        if self.drag.as_ref().is_some_and(|d| d.source == self.win.id)
            && !ctx.input(|i| i.pointer.primary_down())
        {
            let pos = ctx.input(|i| i.pointer.latest_pos());
            if let Some(d) = &mut self.drag {
                d.released = true;
                if let Some(p) = pos {
                    d.local = p;
                }
            }
        }
        self.activate_after_press(&ctx, focused);
        if self.drag.is_some() {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        } else {
            // Resizing at the edges where the system does not do it (not Windows).
            crate::frame::resize_handles(&ctx, full);
        }

        // The font atlas grew this frame: the blurred image used the old texture size; the
        // next frame has the new one.
        if magnified.is_some()
            && self
                .backdrop
                .font_texture_size()
                .is_some_and(|s| s != ctx.fonts(|f| f.font_image_resolution()))
        {
            ctx.request_repaint_of(ViewportId::ROOT);
        }

        // The keys of a focused RDP block go to its session from the window messages; at the end of
        // the frame, so that a click that focused the block counts already.
        self.update_rdp_capture();

        if close_requested {
            // The window only closes when it is no longer shown (or after the question).
            if detached {
                self.close_detached_window(self.win.id);
            } else {
                self.request_close(CloseTarget::Window(self.win.id));
            }
        }

        if let Some(deadline) = self.win.chord.deadline() {
            let left = deadline.saturating_duration_since(now);
            wait = Some(wait.map_or(left, |w| w.min(left)));
        }
        if let Some(w) = wait {
            ctx.request_repaint_after_for(w, ViewportId::ROOT);
        }
        self.win.field_prev = crate::inputs::field_focus(&ctx);
        self.publish_drag_sources();
    }

    /// A press that left the window inactive (a block header or tab, dragsource.rs): released
    /// without dragging something out of the window (a click), the window is activated now, like
    /// a click into any inactive window. A drop into the window activates it in `finish_drag`.
    fn activate_after_press(&mut self, ctx: &egui::Context, focused: bool) {
        let (pressed, released) =
            ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released()));
        if pressed {
            self.win.activate_on_release = !focused;
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.win.drag_cancelled = false;
        }
        if released && std::mem::take(&mut self.win.activate_on_release) && !focused {
            let dragged = self
                .drag
                .as_ref()
                .is_some_and(|d| d.source == self.win.id && d.moved);
            if !dragged {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
    }

    /// Hands the window procedure this window's drag sources (dragsource.rs): the block headers
    /// noted while drawing and the visible tabs.
    fn publish_drag_sources(&self) {
        let hit = &self.win.hit;
        let tabs: Vec<Rect> = if hit.detached {
            Vec::new()
        } else {
            hit.tabs
                .iter()
                .map(|(_, r)| r.intersect(hit.bar))
                .filter(|r| r.is_positive())
                .collect()
        };
        crate::dragsource::publish(self.win.id.0, self.win.screen, self.win.ppp, &tabs);
    }

    /// The open app menu; returns the entry the user chose with the mouse.
    /// Last step of the frame: the text cursor over a terminal block, unless a menu, popup or
    /// overlay lies over the pointer (then it is the arrow or what the menu set).
    fn finish_cursor(&mut self, ctx: &egui::Context) {
        if !std::mem::take(&mut self.win.text_cursor_wanted) {
            return;
        }
        let Some(pos) = ctx.pointer_hover_pos() else {
            return;
        };
        let mut covers = self.win.overlays.clone();
        covers.extend(crate::inputs::popup_rects(ctx));
        covers.extend(crate::inputs::foreground_layer_rects(ctx));
        if !covers.iter().any(|r| r.contains(pos)) {
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        }
    }

    fn paint_menu(&mut self, ui: &egui::Ui, bar: Rect, full: Rect) -> Option<crate::menu::MenuCmd> {
        let (rows, button) = match self.win.menu_block {
            Some((_, button)) => (self.win.menu_rows.clone(), button),
            None => (
                self.app_menu_rows_in(self.win.menu.as_ref().and_then(crate::menu::Menu::sub)),
                crate::tabbar::menu_button(bar),
            ),
        };
        let menu = self.win.menu.as_mut()?;
        let (outcome, rect) = menu.paint(ui, button, full, &rows);
        // Clicks on the menu must not reach the blocks below.
        self.win.overlays.push(rect);
        match outcome {
            crate::menu::MenuOutcome::None => None,
            crate::menu::MenuOutcome::Close => {
                self.win.menu = None;
                self.win.menu_block = None;
                None
            }
            crate::menu::MenuOutcome::Choose(cmd) => {
                // A switch keeps the menu open.
                if !cmd.keeps_menu_open() {
                    self.win.menu = None;
                    self.win.menu_block = None;
                }
                Some(cmd)
            }
        }
    }

    /// The close question with running transfers: "Abbrechen und schließen" goes on (the other questions
    /// may follow), "Weiterlaufen lassen" keeps everything. Enter presses the button under the cursor (starts on
    /// "Weiterlaufen lassen"), Esc keeps everything.
    fn confirm_transfers_dialog(
        &mut self,
        ctx: &egui::Context,
        text: Text,
        cursor: usize,
        keyed: Option<usize>,
    ) {
        let labels = [t::window::cancel_and_close(), t::window::keep_running()];
        let modal =
            egui::Modal::new(Id::unique(("confirm-transfers", self.win.id.0))).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
                ui.add_space(12.0);
                Self::confirm_buttons(ui, &labels, &[0], cursor)
            });
        let mut answer = keyed.or(modal.inner);
        if modal.backdrop_response.clicked() {
            answer = answer.or(Some(1));
        }
        match answer {
            Some(0) => {
                if let Some(c) = self.win.confirm.take() {
                    self.request_close_plan(c.plan);
                }
            }
            Some(_) => self.win.confirm = None,
            None => {}
        }
        if answer.is_some() {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// The close question of the last main window with detached windows open: "Alle Fenster schließen" goes on
    /// as before (the other questions may follow), "Abgedockte Fenster offen lassen" closes only the main window,
    /// "Abbrechen" keeps everything. Enter presses the button under the cursor, Esc cancels.
    fn confirm_detached_dialog(
        &mut self,
        ctx: &egui::Context,
        text: Text,
        cursor: usize,
        keyed: Option<usize>,
    ) {
        let labels = [
            t::window::close_all_windows(),
            t::window::keep_detached(),
            t::window::cancel(),
        ];
        let modal =
            egui::Modal::new(Id::unique(("confirm-detached", self.win.id.0))).show(ctx, |ui| {
                ui.set_max_width(520.0);
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
                ui.add_space(12.0);
                Self::confirm_buttons(ui, &labels, &[0], cursor)
            });
        let mut answer = keyed.or(modal.inner);
        if modal.backdrop_response.clicked() {
            answer = answer.or(Some(2));
        }
        match answer {
            Some(0) => {
                if let Some(mut c) = self.win.confirm.take() {
                    c.plan.detached_asked = true;
                    self.request_close_plan(c.plan);
                }
            }
            Some(1) => {
                if let Some(c) = self.win.confirm.take() {
                    let plan = crate::closing::keep_detached(&self.session, &c.plan);
                    self.request_close_plan(plan);
                }
            }
            Some(_) => self.win.confirm = None,
            None => {}
        }
        if answer.is_some() {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// The close question with durable sessions: "Beenden" ends them on the target, "Weiterlaufen
    /// lassen" only closes the blocks, "Abbrechen" keeps everything.
    fn confirm_durable_dialog(
        &mut self,
        ctx: &egui::Context,
        text: Text,
        cursor: usize,
        keyed: Option<usize>,
    ) {
        let labels = [
            t::window::end_session(),
            t::window::keep_running(),
            t::window::cancel(),
        ];
        let modal =
            egui::Modal::new(Id::unique(("confirm-close", self.win.id.0))).show(ctx, |ui| {
                ui.set_max_width(520.0);
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
                ui.add_space(12.0);
                Self::confirm_buttons(ui, &labels, &[0], cursor)
            });
        let mut answer = keyed.or(modal.inner);
        if modal.backdrop_response.clicked() {
            answer = answer.or(Some(2));
        }
        match answer {
            Some(0) => {
                if let Some(c) = self.win.confirm.take() {
                    self.end_durable(&c.durable);
                    self.close_now(c.plan);
                }
            }
            Some(1) => {
                if let Some(c) = self.win.confirm.take() {
                    self.close_now(c.plan);
                }
            }
            Some(_) => self.win.confirm = None,
            None => {}
        }
        if answer.is_some() {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// "Disconnect all blocks of this connection?" (modal over the window). Enter disconnects,
    /// Esc cancels.
    fn disconnect_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &mut self.win.disconnect else {
            return;
        };
        let text = c.text.clone();
        let opens = c.open_many.is_some();
        let seen = std::mem::replace(&mut c.seen, true);
        // The keys and what they answer: the constants the hints beside the buttons read.
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        let (enter, esc) = (seen && pressed(QUESTION_YES), seen && pressed(QUESTION_NO));
        let mut answer: Option<bool> = None;
        let modal =
            egui::Modal::new(Id::unique(("confirm-disconnect", self.win.id.0))).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let ok = if opens {
                        ui.add(tangram_i18n_egui::button_styled(
                            t::conn::btn_open_all(),
                            |r| r.size(14.0),
                        ))
                    } else {
                        let b =
                            crate::style::danger_button(&t::window::disconnect(), |r| r.size(14.0));
                        ui.add(b)
                    };
                    if ok.clicked() {
                        answer = Some(true);
                    }
                    if ui
                        .add(tangram_i18n_egui::button_styled(t::window::cancel(), |r| {
                            r.size(14.0)
                        }))
                        .clicked()
                    {
                        answer = Some(false);
                    }
                    let ok_label = if opens {
                        t::conn::btn_open_all()
                    } else {
                        t::window::disconnect()
                    };
                    if let Some(hint) = crate::dialog_keys::line(&question_hints(ok_label)) {
                        ui.add(tangram_i18n_egui::label_styled(hint, |r| {
                            r.size(12.0).color(crate::view::ui::DIM)
                        }));
                    }
                });
            });
        if enter {
            answer = Some(true);
        } else if esc || modal.backdrop_response.clicked() {
            answer = answer.or(Some(false));
        }
        match answer {
            Some(true) => {
                if let Some(c) = self.win.disconnect.take() {
                    for key in &c.keys {
                        self.remote.disconnect(key);
                    }
                    if let Some(targets) = c.open_many {
                        self.ask_many_tab(targets);
                    }
                }
            }
            Some(false) => self.win.disconnect = None,
            None => {}
        }
        if answer.is_some() {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// The "About" dialog (Enter or Esc closes it).
    fn about_dialog(&mut self, ctx: &egui::Context) {
        if !self.win.about {
            return;
        }
        let lines = crate::menu::about_lines(&self.config.paths);
        let (enter, esc) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        // The Enter that chose the menu entry arrives in the frame that opens the dialog.
        let mut close = key_closes_dialog(enter || esc, &mut self.win.about_seen);
        // Small windows: the dialog and its notices shrink with the window.
        let screen = ctx.content_rect();
        let max_h = (screen.height() * 0.5).clamp(100.0, 360.0);
        let about_doc = &mut self.win.about_doc;
        let modal = egui::Modal::new(Id::unique(("about", self.win.id.0))).show(ctx, |ui| {
            ui.set_max_width((screen.width() - 60.0).clamp(200.0, 640.0));
            ui.add_space(4.0);
            // Head: the logo (64 points, sharp at any scale) on the left; name, version and license beside it.
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(64.0), egui::Sense::hover());
                crate::logo::paint(ui.painter(), rect);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.add(tangram_i18n_egui::label_styled(
                        Text::data(PRODUCT_NAME),
                        |r| r.size(20.0).strong(),
                    ));
                    for l in lines.iter().take(crate::menu::ABOUT_HEAD_LINES) {
                        ui.add(tangram_i18n_egui::label_styled(l, |r| r.size(13.0)));
                    }
                });
            });
            ui.add_space(6.0);
            for l in lines.iter().skip(crate::menu::ABOUT_HEAD_LINES) {
                ui.add(tangram_i18n_egui::label_styled(l, |r| r.size(13.0)));
            }
            ui.add_space(6.0);
            ui.collapsing_t(t::window::about_notices(), |ui| {
                // The notices file is Markdown data (English, as the licenses are).
                let doc = about_doc
                    .get_or_insert_with(|| crate::about_doc::AboutDoc::parse(crate::menu::NOTICES));
                doc.show(ui, max_h);
            });
            ui.add_space(10.0);
            if ui.button_t(t::window::close()).clicked() {
                close = true;
            }
        });
        if close || modal.backdrop_response.clicked() {
            self.win.about = false;
            self.win.about_seen = false;
            self.win.about_doc = None;
            crate::inputs::forget_label_selection(ctx);
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// Keys of the close question with `labels` (the last one is "Abbrechen"): Tab / Shift+Tab
    /// and the arrow keys move the cursor, Enter presses the button under it, Esc cancels. Not
    /// in the frame that opened the question. Returns the pressed button.
    fn confirm_keys(&mut self, ctx: &egui::Context, n: usize) -> Option<usize> {
        let c = self.win.confirm.as_mut()?;
        let seen = std::mem::replace(&mut c.seen, true);
        let (enter, esc, next, prev) = ctx.input(|i| {
            let shift = i.modifiers.shift;
            let tab = i.key_pressed(egui::Key::Tab);
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
                (tab && !shift) || i.key_pressed(egui::Key::ArrowRight),
                (tab && shift) || i.key_pressed(egui::Key::ArrowLeft),
            )
        });
        if !seen || n == 0 {
            return None;
        }
        // The table the key hints under the question read (`confirm_buttons`).
        crate::dialog_keys::step_index(&mut c.cursor, n, (next, prev, enter, esc))
    }

    /// The buttons of a close question (`danger`: the one that ends something) with the button
    /// under the keyboard cursor outlined, and the key hint. Returns the clicked button. The row
    /// wraps in a narrow window (slim window of a detached block), so no button is cut off.
    pub(crate) fn confirm_buttons(
        ui: &mut egui::Ui,
        labels: &[Text],
        danger: &[usize],
        cursor: usize,
    ) -> Option<usize> {
        let hints = crate::dialog_keys::index_hints(labels, cursor);
        Self::confirm_buttons_with(ui, labels, danger, cursor, &hints)
    }

    /// [`Self::confirm_buttons`] with the key hints of the caller (a question whose keyboard is not a row of
    /// buttons, e.g. a name field with "Speichern" and "Abbrechen").
    pub(crate) fn confirm_buttons_with(
        ui: &mut egui::Ui,
        labels: &[Text],
        danger: &[usize],
        cursor: usize,
        hints: &[KeyHint],
    ) -> Option<usize> {
        let mut clicked = None;
        ui.horizontal_wrapped(|ui| {
            for (i, label) in labels.iter().enumerate() {
                let mut b = if danger.contains(&i) {
                    crate::style::danger_button(label, |r| r.size(14.0))
                } else {
                    tangram_i18n_egui::button_styled(label, |r| r.size(14.0))
                };
                if i == cursor {
                    b = b.stroke(egui::Stroke::new(2.0, crate::style::accent()));
                }
                if ui.add(b).clicked() {
                    clicked = Some(i);
                }
            }
            // Enter, Esc and Tab with what each does now; the last button is the one that keeps everything as it
            // is ("Abbrechen", "Weiterlaufen lassen").
            if let Some(hint) = crate::dialog_keys::line(hints) {
                ui.add(tangram_i18n_egui::label_styled(hint, |r| {
                    r.size(12.0).color(crate::view::ui::DIM)
                }));
            }
        });
        clicked
    }

    /// The close question with unsaved files: "Speichern", "Nicht speichern",
    /// "Abbrechen". Enter presses the button under the cursor ("Speichern", or "Abbrechen" if a
    /// terminal asks too), Esc cancels.
    fn confirm_unsaved_dialog(
        &mut self,
        ctx: &egui::Context,
        text: Text,
        cursor: usize,
        mut answer: Option<usize>,
    ) -> Option<usize> {
        let labels = [
            t::window::save(),
            t::window::dont_save(),
            t::window::cancel(),
        ];
        let modal =
            egui::Modal::new(Id::unique(("confirm-unsaved", self.win.id.0))).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
                ui.add_space(12.0);
                Self::confirm_buttons(ui, &labels, &[1], cursor)
            });
        answer = answer.or(modal.inner);
        if modal.backdrop_response.clicked() {
            answer = answer.or(Some(2));
        }
        let a = answer?;
        if let Some(c) = self.win.confirm.take() {
            match a {
                0 => self.save_then_close(c.plan, &c.unsaved),
                1 => self.close_or_ask_sessions(c.plan),
                _ => {}
            }
        }
        Some(a)
    }

    /// The "really close?" question (modal over the window): the confirming button and
    /// "Abbrechen". Enter presses the button under the cursor (the confirming one, or
    /// "Abbrechen" if a terminal asks), Esc cancels.
    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.win.confirm else {
            return;
        };
        let n = c.buttons();
        let before = c.cursor;
        let keyed = self.confirm_keys(ctx, n);
        let Some(c) = &self.win.confirm else {
            return;
        };
        let text = c.text.clone();
        let cursor = c.cursor;
        if let Some(step) = c.quit {
            let root = c.root.clone();
            self.confirm_quit_dialog(ctx, (step, text, root, cursor), keyed);
            if cursor != before {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        }
        let button = crate::closing::confirm_button(&c.plan);
        if c.detached_choice {
            self.confirm_detached_dialog(ctx, text, cursor, keyed);
            if cursor != before {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        }
        if c.transfers > 0 {
            self.confirm_transfers_dialog(ctx, text, cursor, keyed);
            if cursor != before {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        }
        if !c.unsaved.is_empty() {
            let answer = self.confirm_unsaved_dialog(ctx, text, cursor, keyed);
            if answer.is_some() || cursor != before {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        }
        if !c.durable.is_empty() {
            self.confirm_durable_dialog(ctx, text, cursor, keyed);
            if cursor != before {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        }
        let labels = [button, t::window::cancel()];
        let mut answer = keyed;
        let modal =
            egui::Modal::new(Id::unique(("confirm-close", self.win.id.0))).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
                ui.add_space(12.0);
                Self::confirm_buttons(ui, &labels, &[0], cursor)
            });
        answer = answer.or(modal.inner);
        if modal.backdrop_response.clicked() {
            answer = answer.or(Some(1));
        }
        match answer {
            Some(0) => {
                if let Some(c) = self.win.confirm.take() {
                    self.close_now(c.plan);
                }
            }
            Some(_) => self.win.confirm = None,
            None => {}
        }
        // Also when only the cursor moved.
        if answer.is_some() || cursor != before {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }
}

/// The smallest session window (points).
pub(crate) const MIN_INNER_SIZE: [f32; 2] = [300.0, 200.0];

/// The minimum size capped by the maximum: a minimum above the maximum is a protocol error
/// under Wayland (KWin ends the connection). winit never goes below 2x1 there.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn min_for_max(min: [f32; 2], max: Vec2) -> Vec2 {
    vec2(min[0].min(max.x), min[1].min(max.y))
}

/// Whether a key press that closes a dialog counts: not in the frame that opened it (`seen` is
/// false then; the Enter that chose the menu entry arrives there). `seen` must be updated in
/// every frame, not only on key presses: the first Esc after opening has to close the dialog.
fn key_closes_dialog(pressed: bool, seen: &mut bool) -> bool {
    let was_seen = std::mem::replace(seen, true);
    pressed && was_seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::split_area;

    #[test]
    fn the_yes_no_question_hints_name_the_answers() {
        let line = crate::dialog_keys::line(&question_hints(t::window::disconnect()))
            .expect("hints")
            .resolve_in(tangram_i18n::Lang::En);
        assert_eq!(line, "Enter: Disconnect · Esc: Cancel");
        assert_eq!(QUESTION_YES, egui::Key::Enter);
        assert_eq!(QUESTION_NO, egui::Key::Escape);
    }

    #[test]
    fn the_first_esc_after_opening_closes_a_dialog() {
        let mut seen = false;
        // The opening frame: a key press there is the one that opened the dialog.
        assert!(!key_closes_dialog(true, &mut seen));
        let mut seen = false;
        // A quiet opening frame, then the first Esc.
        assert!(!key_closes_dialog(false, &mut seen));
        assert!(key_closes_dialog(true, &mut seen));
    }
    use tangram_config::SidebarSide;

    fn full() -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))
    }

    #[test]
    fn sidebar_reaches_the_bottom_and_the_status_bar_ends_at_it() {
        for side in [SidebarSide::Right, SidebarSide::Left] {
            let (bar, status, area, sb) = window_rects(full(), |b| split_area(b, true, side, 56.0));
            let Some(sb) = sb else {
                panic!("sidebar expected");
            };
            assert_eq!(bar.width(), 1000.0);
            assert_eq!(sb.min.y, TABBAR_H);
            assert_eq!(sb.max.y, 600.0);
            assert_eq!(status.max.y, 600.0);
            assert_eq!(status.height(), STATUS_H);
            assert!(area.max.y <= status.min.y);
            match side {
                SidebarSide::Right => {
                    assert_eq!(status.max.x, sb.min.x);
                    assert_eq!(status.min.x, 0.0);
                }
                SidebarSide::Left => {
                    assert_eq!(status.min.x, sb.max.x);
                    assert_eq!(status.max.x, 1000.0);
                }
            }
            assert!(!area.intersects(sb));
        }
    }

    #[test]
    fn hidden_sidebar_gives_a_full_width_status_bar() {
        let (_, status, area, sb) =
            window_rects(full(), |b| split_area(b, false, SidebarSide::Right, 56.0));
        assert!(sb.is_none());
        assert_eq!(status.width(), 1000.0);
        assert_eq!(area.width(), 1000.0 - 2.0 * GAP);
    }
}
