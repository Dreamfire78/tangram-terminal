//! Detaching blocks into slim windows, docking them back, and tabs into new windows.
//!
//! The model lives in `tangram-layout` (`Session::detach_block`, `dock_block`,
//! `move_tab_to_new_window`); a detached block keeps its view (terminal, SSH channel,
//! scrollback), only its place in the session changes. Here: where the new windows appear,
//! moving a detached window by its block title, and what a slim window offers.
//!
//! Slim window: only the block with its header, no tab bar,
//! sidebar or status bar; frame, translucency and design as the other windows. Shortcuts that
//! need tabs (or would add blocks) do nothing there ([`allowed_in_detached`]).

use std::time::Duration;

use eframe::egui::{self, Pos2, Vec2, ViewportCommand, ViewportId, vec2};
use tangram_layout::{BlockId, TabId, WindowId};

use crate::actions::Action;
use crate::app::{GAP, TangramApp, to_layout};
use crate::dnd::{Drag, DragKind, WindowMove};
use crate::tabbar::TABBAR_H;
use crate::window::WinState;

/// Smallest inner size of a new detached window (points; the window minimum is 300×200).
const MIN_DETACHED: Vec2 = Vec2::new(320.0, 200.0);
/// How often a moving detached window follows the pointer (it gets no events while hidden).
const MOVE_TICK: Duration = Duration::from_millis(16);
/// Horizontal place of the pointer on the tab bar of a window opened by dropping a tab.
const TAB_GRAB_X: f32 = 80.0;

/// Whether `action` does something in the slim window of a detached block.
pub(crate) fn allowed_in_detached(action: Action) -> bool {
    !matches!(
        action,
        Action::NewBlock
            | Action::Split(_)
            | Action::Magnify
            | Action::NewTab
            | Action::CloseTab
            | Action::RenameTab
            | Action::NextTab
            | Action::PrevTab
            | Action::GotoTab(_)
            | Action::Connections
            | Action::Settings(_)
            | Action::Sidebar
            | Action::Menu
            | Action::Multiexec
            | Action::ArrangeBlocks
            | Action::DistributeBlocks
            | Action::MergeTabs
            | Action::BlockToNewTab
            | Action::ChooseShell
    )
}

/// Inner size of a detached window for a block of `block` points (with the gap around it).
pub(crate) fn detached_size(block: Vec2) -> Vec2 {
    (block + vec2(2.0 * GAP, 2.0 * GAP)).max(MIN_DETACHED)
}

/// Outer top-left (points) of a window that should have the pointer (`screen`, physical
/// pixels) at `grab` from its top-left; `ppp` of the window the drag came from.
pub(crate) fn place_at_pointer(screen: Pos2, grab: Vec2, ppp: f32) -> Pos2 {
    let ppp = if ppp > 0.0 { ppp } else { 1.0 };
    (screen.to_vec2() / ppp - grab).to_pos2()
}

/// Where the end of a window move puts the detached window (outer top-left, points), if anywhere.
///
/// Only a window that really moved gets a position. Every press on the header of a
/// detached window starts a window move – also the press of a header button and of a double
/// click on the title – and winit's `set_outer_position` ends a maximize. Sending the start
/// position after a release on the spot took back the maximize the click had just sent (or
/// moved a restored window to the corner of the maximized one), depending on whether the click
/// or the release of the move came first in the frame.
///
/// `cancelled`: Esc or a release on the spot (back to the start, if the window was moved; a
/// window that was maximized goes back to its normal place and is maximized again); else a drop
/// at `screen` (physical pixels), only after the pointer `moved`.
pub(crate) fn move_end(
    mv: &WindowMove,
    cancelled: bool,
    moved: bool,
    screen: Option<Pos2>,
) -> MoveEnd {
    if cancelled {
        return match (mv.sent, mv.maximized_from) {
            (None, _) => MoveEnd::default(),
            (Some(_), Some(normal)) => MoveEnd {
                pos: Some(normal),
                maximize: true,
            },
            (Some(_), None) => MoveEnd {
                pos: Some(mv.start),
                maximize: false,
            },
        };
    }
    if !moved {
        return MoveEnd::default();
    }
    MoveEnd {
        pos: screen.map(|p| place_at_pointer(p, mv.grab * (1.0 / mv.ppp.max(0.01)), mv.ppp)),
        maximize: false,
    }
}

/// What the end of a window move does to the window ([`move_end`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct MoveEnd {
    /// New outer top-left (points).
    pub pos: Option<Pos2>,
    /// Maximize it again (after the position).
    pub maximize: bool,
}

/// Whether a window move really starts with the pointer at `screen` (physical pixels): it moved
/// beyond the drag slop and egui no longer takes the press as a click. Else a press with a few
/// pixels of travel would both move the window (which ends a maximize) and click a header
/// button or double click the title.
pub(crate) fn window_move_started(mv: &WindowMove, screen: Pos2) -> bool {
    !mv.click_possible && crate::dnd::moved_beyond(mv.press, screen, crate::dnd::DRAG_SLOP * mv.ppp)
}

/// Pointer minus the outer top-left (physical pixels) of a maximized window once it is restored
/// by moving it, like Windows does: the pointer keeps its share of the width of the window
/// (and its height above the title). `screen`: pointer (pixels); `inner`: client area of the
/// maximized window and `normal_width` the inner width of the restored one (points).
pub(crate) fn restored_grab(screen: Pos2, inner: egui::Rect, ppp: f32, normal_width: f32) -> Vec2 {
    let at = screen - (inner.min.to_vec2() * ppp).to_pos2();
    let width = inner.width() * ppp;
    let share = if width > 0.0 {
        (at.x / width).clamp(0.0, 1.0)
    } else {
        0.0
    };
    vec2(share * normal_width * ppp, at.y.max(0.0))
}

/// What dragging a block header does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeaderDrag {
    /// A drag of the block (docked: to another place or out of the window; detached: the
    /// window follows the pointer where the system tells where it is, `cursor.rs`).
    Block,
    /// The desktop moves the detached window (Wayland: `ViewportCommand::StartDrag`, i.e.
    /// `xdg_toplevel.move`); the program learns nothing of the move.
    DesktopMove,
    /// Nothing (yet): this press already handed the move to the desktop, or the window has no
    /// keyboard focus yet (egui-winit drops `StartDrag` then; the header reports the drag again
    /// next frame while the button is held).
    Nothing,
}

/// What a header drag does: in a detached window on a system where the program cannot place
/// windows (`positions` false: Wayland) the desktop moves it, once per press (`press`: egui's
/// press start time; `handed`: the press of the last move handed to the desktop), and only
/// with the keyboard focus (`focused`).
///
/// Once per press because the desktop takes the pointer for the move and the release never
/// reaches the window: egui keeps the button down and the header keeps reporting the drag.
pub(crate) fn header_drag_mode(
    detached: bool,
    positions: bool,
    focused: bool,
    press: Option<f64>,
    handed: Option<f64>,
) -> HeaderDrag {
    if !detached || positions {
        HeaderDrag::Block
    } else if !focused || (press.is_some() && press == handed) {
        HeaderDrag::Nothing
    } else {
        HeaderDrag::DesktopMove
    }
}

/// Whether the pointer at `local` (points from the window's top-left) is outside the window
/// whose own area is `content`. Where the position of a window is not known (Wayland) this is
/// all the program learns of a drop outside: the window keeps getting the pointer while the
/// button is held, also beyond its edges.
pub(crate) fn outside_window(content: egui::Rect, local: Pos2) -> bool {
    content.is_positive() && !content.contains(local)
}

impl TangramApp {
    /// A block header was dragged beyond the drag threshold ([`header_drag_mode`]).
    pub(crate) fn header_drag(&mut self, ctx: &egui::Context, id: BlockId, pos: Pos2) {
        let press = ctx.input(|i| i.pointer.press_start_time());
        let mode = header_drag_mode(
            self.in_detached_window(),
            crate::winsys::has_positions(),
            self.win.focused,
            press,
            self.win.desktop_move_press,
        );
        match mode {
            HeaderDrag::Block => self.start_drag(DragKind::Block(id), pos),
            HeaderDrag::DesktopMove => {
                self.win.desktop_move_press = press;
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            HeaderDrag::Nothing => {}
        }
    }

    pub(crate) fn window_is_detached(&self, id: WindowId) -> bool {
        self.session.window(id).is_some_and(|w| w.is_detached())
    }

    /// The window being drawn is the slim window of a detached block.
    pub(crate) fn in_detached_window(&self) -> bool {
        self.window_is_detached(self.win.id)
    }

    /// Header title of a block (also for view blocks such as connections or directories).
    pub(crate) fn block_title(&self, id: BlockId) -> String {
        match self.blocks.get(&id) {
            Some(v) => v.header_title().to_owned(),
            None => self.view_header(id).map(|h| h.title).unwrap_or_default(),
        }
    }

    /// Detaches block `id` into a new slim window: outer top-left `pos` (points; `None`: the
    /// system places it), the block gets `block_size` points.
    pub(crate) fn detach_block_at(&mut self, id: BlockId, pos: Option<Pos2>, block_size: Vec2) {
        let Ok(nw) = self.session.detach_block(id) else {
            return;
        };
        let mut ws = WinState::new(nw.window, detached_size(block_size), pos);
        ws.scroll_to_active = false;
        self.windows.insert(nw.window, ws);
    }

    /// Header button "detach" in a normal window: the slim window takes the place of the block.
    pub(crate) fn detach_in_place(&mut self, id: BlockId) {
        let rect = self
            .win
            .hit
            .blocks
            .iter()
            .find(|(b, _)| *b == id)
            .map(|(_, r)| *r);
        let (pos, size) = match (rect, self.win.screen) {
            (Some(r), Some(screen)) => (
                Some(screen.min + r.min.to_vec2() - vec2(GAP, GAP)),
                r.size(),
            ),
            (Some(r), None) => (None, r.size()),
            _ => (None, vec2(640.0, 400.0)),
        };
        self.detach_block_at(id, pos, size);
    }

    /// The active tab of the most recently focused normal window (where a block whose origin
    /// tab is gone docks).
    pub(crate) fn fallback_tab(&self) -> Option<TabId> {
        let mut wins: Vec<&WinState> = self
            .windows
            .values()
            .filter(|w| !self.window_is_detached(w.id))
            .collect();
        wins.sort_by_key(|w| std::cmp::Reverse(w.focus_time));
        wins.into_iter()
            .find_map(|w| self.session.window(w.id)?.active_tab)
            .or_else(|| {
                self.session
                    .windows
                    .iter()
                    .filter(|w| !w.is_detached())
                    .find_map(|w| w.active_tab)
            })
    }

    /// Header button "dock" in a detached window: back into the origin tab, else into the
    /// active tab of the last focused window; the window of that tab is brought to the front.
    pub(crate) fn dock(&mut self, ctx: &egui::Context, id: BlockId) {
        let fallback = self.fallback_tab();
        let target = self.session.dock_target(id, fallback);
        let target_window = target.and_then(|t| self.session.window_of_tab(t));
        let area = target_window
            .and_then(|w| self.win_state(w))
            .map(|w| w.hit.area)
            .filter(|a| a.is_positive())
            .unwrap_or_else(|| egui::Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0)));
        if self
            .session
            .dock_block(id, fallback, to_layout(area), GAP)
            .is_err()
        {
            return;
        }
        if let Some(w) = target_window.and_then(|w| self.win_state_mut(w)) {
            w.scroll_to_active = true;
            ctx.send_viewport_cmd_to(w.viewport, ViewportCommand::Focus);
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    /// Closing a detached window (system close, Alt+F4) closes its block, like the close button
    /// of the block. The last window of the program closes like any last window (the program
    /// ends and the block comes back at the next start).
    pub(crate) fn close_detached_window(&mut self, wid: WindowId) {
        if self.session.windows.len() <= 1 {
            self.request_close(crate::closing::CloseTarget::Window(wid));
            return;
        }
        let block = self
            .session
            .window(wid)
            .and_then(|w| w.active())
            .and_then(|t| t.blocks().first().copied());
        if let Some(b) = block {
            self.close_block(b);
        }
    }

    /// Starts moving the current (detached) window with the pointer, if the system tells where
    /// the pointer is (Windows, X11; cursor.rs). Wayland tells no client where the pointer is
    /// outside its windows, nor lets it place a window: there the desktop moves the window
    /// ([`header_drag_mode`]) and this is not reached.
    pub(crate) fn window_move_start(&self) -> Option<WindowMove> {
        let screen = crate::cursor::screen_pos()?;
        let outer = self.win.placed()?;
        let ppp = self.win.ppp;
        // A maximized window is restored when it starts to move (winit ends the maximize with
        // the first position); it then keeps the pointer at the same share of its width.
        let normal = self
            .session
            .window(self.win.id)
            .and_then(|w| w.bounds)
            .filter(|b| self.win.maximized && b.width > 0.0);
        let (grab, maximized_from) = match (normal, self.win.screen) {
            (Some(b), Some(inner)) => (
                restored_grab(screen, inner, ppp, b.width),
                Some(Pos2::new(b.x, b.y)),
            ),
            _ => (screen - (outer.min.to_vec2() * ppp).to_pos2(), None),
        };
        Some(WindowMove {
            grab,
            start: outer.min,
            press: screen,
            ppp,
            hidden: false,
            sent: None,
            click_possible: true,
            maximized_from,
        })
    }

    /// Once per frame while a detached window is moved by its block title: follows the pointer,
    /// hides the window where the block can dock (there the drag shows where it would go,
    /// [`crate::dnd::hides_moving_window`]) and notices the release.
    pub(crate) fn drive_window_move(&mut self, ctx: &egui::Context) {
        let Some(d) = self.drag.clone() else {
            return;
        };
        let Some(mut mv) = d.window_move else {
            return;
        };
        if d.cancelled || d.released {
            return; // finish_drag ends it
        }
        let Some(viewport) = self.windows.get(&d.source).map(|w| w.viewport) else {
            return;
        };
        let mut d2 = d.clone();
        if let Some(p) = crate::cursor::screen_pos() {
            d2.screen = Some(p);
            d2.moved |= window_move_started(&mv, p);
        }
        if crate::cursor::primary_down() == Some(false) {
            d2.released = true;
        }
        // Before the pointer really moved, the press may still become a click on a button.
        let over_target = d2.moved
            && self.window_under(&d2).is_some_and(|(wid, pos)| {
                self.windows.get(&wid).is_some_and(|w| {
                    crate::dnd::hides_moving_window(
                        d2.kind,
                        &w.hit,
                        pos,
                        self.drag_own_tab(d2.kind),
                        mv.hidden,
                        self.dock_edge_percent(),
                    )
                })
            });
        if over_target != mv.hidden {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Visible(!over_target));
            mv.hidden = over_target;
            if !over_target {
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
            }
        }
        if !mv.hidden
            && d2.moved
            && let Some(p) = d2.screen
        {
            let pos = place_at_pointer(p, mv.grab * (1.0 / mv.ppp.max(0.01)), mv.ppp);
            if mv.sent != Some(pos) {
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::OuterPosition(pos));
                mv.sent = Some(pos);
            }
        }
        d2.window_move = Some(mv);
        self.drag = Some(d2);
        ctx.request_repaint_after_for(MOVE_TICK, ViewportId::ROOT);
    }

    /// The end of a drag that moved a detached window: Esc puts it back, else it stays at the
    /// pointer. A hidden window is shown again (if it still exists).
    pub(crate) fn end_window_move(&mut self, ctx: &egui::Context, d: &Drag, cancelled: bool) {
        let Some(mv) = d.window_move else {
            return;
        };
        let Some(viewport) = self
            .windows
            .get(&d.source)
            .filter(|_| self.session.window(d.source).is_some())
            .map(|w| w.viewport)
        else {
            return;
        };
        let end = move_end(&mv, cancelled, d.moved, d.screen);
        if let Some(p) = end.pos {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::OuterPosition(p));
        }
        if end.maximize {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Maximized(true));
        }
        if mv.hidden {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
        }
    }

    /// A drag released outside all windows: a block is detached (or its detached window moved
    /// there), a tab opens in a new window; both at the pointer.
    ///
    /// Wayland (no window positions): a docked block or a tab (unless it is the only one of its
    /// window) leaves its window into a new window the desktop places.
    pub(crate) fn drop_outside(&mut self, ctx: &egui::Context, d: &Drag) {
        let Some(screen) = d.screen else {
            if !crate::winsys::has_positions() {
                match d.kind {
                    DragKind::Block(b) if self.session.detached_window_of(b).is_none() => {
                        self.detach_block_at(b, None, d.size);
                    }
                    DragKind::Tab(tab) => self.tab_to_new_window(ctx, tab, None, d.size),
                    _ => return,
                }
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        };
        let ppp = self.windows.get(&d.source).map_or(1.0, |w| w.ppp);
        match d.kind {
            DragKind::Block(b) if self.session.detached_window_of(b).is_some() => {
                if d.window_move.is_some() {
                    self.end_window_move(ctx, d, false);
                } else if let Some(w) = self.windows.get(&d.source) {
                    // Without a system pointer the window moves on release.
                    let pos = place_at_pointer(screen, d.grab + vec2(GAP, GAP), ppp);
                    ctx.send_viewport_cmd_to(w.viewport, ViewportCommand::OuterPosition(pos));
                }
            }
            DragKind::Block(b) => {
                let pos = place_at_pointer(screen, d.grab + vec2(GAP, GAP), ppp);
                self.detach_block_at(b, Some(pos), d.size);
            }
            DragKind::Tab(tab) => {
                let grab = vec2(d.grab.x.min(TAB_GRAB_X), d.grab.y.clamp(0.0, TABBAR_H));
                let pos = place_at_pointer(screen, grab, ppp);
                self.tab_to_new_window(ctx, tab, Some(pos), d.size);
            }
            // Released outside all windows, a file tab stays in its block (`dnd.rs`).
            DragKind::Files(_) | DragKind::FileTab(..) => {}
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    /// Opens `tab` in a new window, at `pos` (`None`: the desktop places it, Wayland). The only
    /// tab of a window moves its window to `pos` instead (nothing without a position).
    fn tab_to_new_window(
        &mut self,
        ctx: &egui::Context,
        tab: TabId,
        pos: Option<Pos2>,
        size: Vec2,
    ) {
        let Some(src) = self.session.window_of_tab(tab) else {
            return;
        };
        let tabs = self.session.window(src).map_or(0, |w| w.tabs.len());
        match tab_drop_outside(tabs, pos.is_some()) {
            TabOutside::MoveWindow => {
                if let (Some(pos), Some(w)) = (pos, self.windows.get(&src)) {
                    ctx.send_viewport_cmd_to(w.viewport, ViewportCommand::OuterPosition(pos));
                }
                return;
            }
            TabOutside::Stay => return,
            TabOutside::NewWindow => {}
        }
        let Ok((wid, _)) = self.session.move_tab_to_new_window(tab) else {
            return;
        };
        self.windows.insert(wid, WinState::new(wid, size, pos));
    }
}

/// What a tab released outside all windows does.
#[derive(Debug, PartialEq, Eq)]
enum TabOutside {
    /// Opens in a new window.
    NewWindow,
    /// The only tab of its window: the window moves there.
    MoveWindow,
    /// The only tab and no position to move to (Wayland): nothing.
    Stay,
}

fn tab_drop_outside(tabs_in_window: usize, has_pos: bool) -> TabOutside {
    match (tabs_in_window, has_pos) {
        (0 | 1, true) => TabOutside::MoveWindow,
        (0 | 1, false) => TabOutside::Stay,
        _ => TabOutside::NewWindow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::Direction;

    #[test]
    fn a_tab_outside_opens_a_window_unless_it_is_the_only_one() {
        assert_eq!(tab_drop_outside(3, true), TabOutside::NewWindow);
        assert_eq!(tab_drop_outside(2, false), TabOutside::NewWindow);
        assert_eq!(tab_drop_outside(1, true), TabOutside::MoveWindow);
        assert_eq!(tab_drop_outside(1, false), TabOutside::Stay);
    }

    #[test]
    fn shortcuts_that_need_tabs_do_nothing_when_detached() {
        for a in [
            Action::NewTab,
            Action::NextTab,
            Action::GotoTab(2),
            Action::Split(Direction::Right),
            Action::NewBlock,
            Action::Settings(None),
            Action::Sidebar,
            Action::ChooseShell,
            Action::Multiexec,
            Action::ArrangeBlocks,
            Action::DistributeBlocks,
            Action::MergeTabs,
        ] {
            assert!(!allowed_in_detached(a), "{a:?}");
        }
        for a in [
            Action::Copy,
            Action::Paste,
            Action::Find,
            Action::CloseBlock,
            Action::ZoomIn,
            Action::BlockZoomIn,
            Action::NewWindow,
            Action::Quit,
            Action::Fullscreen,
            Action::RdpFullscreen,
            Action::Disconnect,
        ] {
            assert!(allowed_in_detached(a), "{a:?}");
        }
    }

    fn window_move(sent: Option<Pos2>) -> WindowMove {
        WindowMove {
            grab: vec2(60.0, 30.0),
            start: Pos2::new(100.0, 50.0),
            press: Pos2::new(210.0, 105.0),
            ppp: 1.5,
            hidden: false,
            sent,
            click_possible: false,
            maximized_from: None,
        }
    }

    fn pos_only(p: Pos2) -> MoveEnd {
        MoveEnd {
            pos: Some(p),
            maximize: false,
        }
    }

    #[test]
    fn the_window_moves_only_when_the_press_is_no_click() {
        // Pressed at pixel (210, 105); slop 4 pt = 6 px.
        let mut mv = window_move(None);
        let far = Pos2::new(230.0, 105.0);
        assert!(window_move_started(&mv, far));
        assert!(!window_move_started(&mv, Pos2::new(215.0, 105.0)));
        // egui may still take it as a click on a header button / the title: the window stays.
        mv.click_possible = true;
        assert!(!window_move_started(&mv, far));
    }

    #[test]
    fn a_window_that_did_not_move_keeps_its_place_and_maximize() {
        // A click on a header button or a double click on the title: the press started a
        // window move, the release is on the spot. No position, else winit undoes the maximize.
        let none = MoveEnd::default();
        let mut mv = window_move(None);
        assert_eq!(move_end(&mv, true, false, None), none);
        assert_eq!(
            move_end(&mv, true, false, Some(Pos2::new(300.0, 90.0))),
            none
        );
        // Not cancelled, but the pointer never left the slop either.
        assert_eq!(
            move_end(&mv, false, false, Some(Pos2::new(300.0, 90.0))),
            none
        );
        // Esc before the window was moved (e.g. it was hidden over a drop target at once).
        assert_eq!(move_end(&mv, true, true, None), none);
        mv.maximized_from = Some(Pos2::new(200.0, 150.0));
        assert_eq!(move_end(&mv, true, true, None), none);
    }

    #[test]
    fn a_moved_window_goes_back_on_esc_and_stays_at_the_pointer_on_drop() {
        let mut mv = window_move(Some(Pos2::new(180.0, 90.0)));
        let at = Some(Pos2::new(600.0, 300.0));
        assert_eq!(
            move_end(&mv, true, true, at),
            pos_only(Pos2::new(100.0, 50.0))
        );
        // Pointer at pixel (600, 300) at 150 %, grabbed 60/30 px in: point (360, 180).
        assert_eq!(
            move_end(&mv, false, true, at),
            pos_only(Pos2::new(360.0, 180.0))
        );
        assert_eq!(move_end(&mv, false, true, None), MoveEnd::default());
        // Moved out of a maximize: Esc puts it back to its normal place and maximizes it again.
        mv.maximized_from = Some(Pos2::new(200.0, 150.0));
        assert_eq!(
            move_end(&mv, true, true, at),
            MoveEnd {
                pos: Some(Pos2::new(200.0, 150.0)),
                maximize: true
            }
        );
        assert_eq!(
            move_end(&mv, false, true, at),
            pos_only(Pos2::new(360.0, 180.0))
        );
    }

    #[test]
    fn a_maximized_window_keeps_the_pointer_at_its_share_of_the_width() {
        // Maximized: client 0..2560 x 0..1440 points at 150 %; pointer at 3/4 of the width,
        // 20 points down. Restored width 1000 points: the pointer sits at 750 points.
        let inner = egui::Rect::from_min_size(Pos2::ZERO, vec2(2560.0, 1440.0));
        let g = restored_grab(Pos2::new(2880.0, 30.0), inner, 1.5, 1000.0);
        assert_eq!(g, vec2(1125.0, 30.0));
        // The window then lies under the pointer: its top-left is 750 points left of it.
        assert_eq!(
            place_at_pointer(Pos2::new(2880.0, 30.0), g / 1.5, 1.5),
            Pos2::new(1170.0, 0.0)
        );
        // Outside the client area (the hidden frame of a maximized window): clamped.
        let g = restored_grab(Pos2::new(-10.0, -5.0), inner, 1.5, 1000.0);
        assert_eq!(g, vec2(0.0, 0.0));
    }
    #[test]
    fn wayland_hands_the_move_of_a_detached_window_to_the_desktop_once_per_press() {
        use HeaderDrag::*;
        // Windows, X11: always a drag of the block (the detached window follows the pointer).
        assert_eq!(header_drag_mode(true, true, true, Some(1.0), None), Block);
        assert_eq!(header_drag_mode(false, true, true, Some(1.0), None), Block);
        // Wayland, docked block: a drag of the block (moving it, or out of the window).
        assert_eq!(
            header_drag_mode(false, false, true, Some(1.0), Some(1.0)),
            Block
        );
        // Wayland, detached window: the desktop moves it, once for this press.
        assert_eq!(
            header_drag_mode(true, false, true, Some(1.0), None),
            DesktopMove
        );
        assert_eq!(
            header_drag_mode(true, false, true, Some(1.0), Some(1.0)),
            Nothing
        );
        // The next press moves it again.
        assert_eq!(
            header_drag_mode(true, false, true, Some(2.5), Some(1.0)),
            DesktopMove
        );
        assert_eq!(header_drag_mode(true, false, true, None, None), DesktopMove);
        // Without the keyboard focus egui-winit would drop the move: wait for the focus.
        assert_eq!(
            header_drag_mode(true, false, false, Some(3.0), None),
            Nothing
        );
        assert_eq!(
            header_drag_mode(true, false, false, Some(3.0), None),
            header_drag_mode(true, false, false, Some(3.0), Some(1.0))
        );
    }

    #[test]
    fn a_pointer_beyond_the_edges_is_outside_the_window() {
        let content = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        assert!(!outside_window(content, Pos2::new(10.0, 10.0)));
        assert!(!outside_window(content, Pos2::new(0.0, 0.0)));
        assert!(outside_window(content, Pos2::new(-1.0, 300.0)));
        assert!(outside_window(content, Pos2::new(400.0, 600.5)));
        assert!(outside_window(content, Pos2::new(900.0, 10.0)));
        // Size not known yet: never outside.
        assert!(!outside_window(
            egui::Rect::NOTHING,
            Pos2::new(-50.0, -50.0)
        ));
    }

    #[test]
    fn detached_window_size_and_place() {
        assert_eq!(detached_size(vec2(600.0, 400.0)), vec2(608.0, 408.0));
        assert_eq!(detached_size(vec2(100.0, 50.0)), MIN_DETACHED);
        // 150 % scale: pointer at pixel (900, 600) = point (600, 400); grabbed 40/10 in.
        assert_eq!(
            place_at_pointer(Pos2::new(900.0, 600.0), vec2(40.0, 10.0), 1.5),
            Pos2::new(560.0, 390.0)
        );
        assert_eq!(
            place_at_pointer(Pos2::new(10.0, 10.0), Vec2::ZERO, 0.0),
            Pos2::new(10.0, 10.0)
        );
    }
}
