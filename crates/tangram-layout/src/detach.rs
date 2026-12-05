//! Detaching blocks into their own slim window and docking them back, and opening a
//! tab in a new window.
//!
//! A detached block lives in a normal [`Window`] marked [`Window::detached`]: one tab (never
//! shown) with exactly this one block. So everything that finds, moves, saves and restores
//! blocks keeps working; the session only has to keep that window from taking more tabs or
//! blocks ([`SessionError::Detached`]) and remove it once its block is gone.

use crate::geom::Rect;
use crate::ids::{BlockId, TabId, WindowId};
use crate::session::{NewWindow, Session, SessionError};
use crate::tab::Tab;
use crate::window::{Detached, Window};

/// Name of the (hidden) tab of a detached window; shown if the window becomes a normal one.
const DETACHED_TAB_NAME: &str = "Tab 1";

impl Session {
    /// The detached window holding block `id`, if the block is detached.
    pub fn detached_window_of(&self, id: BlockId) -> Option<WindowId> {
        let (w, _) = self.locate_block(id)?;
        self.window(w).filter(|w| w.is_detached()).map(|w| w.id)
    }

    /// Moves block `id` out of its tab into a new detached window (the block keeps running;
    /// only its place changes). The source tab stays, also when it becomes empty, and stays
    /// the active tab of its window. A block that is already detached cannot be detached again.
    pub fn detach_block(&mut self, id: BlockId) -> Result<NewWindow, SessionError> {
        let (src_window, src_tab) = self
            .locate_block(id)
            .ok_or(SessionError::UnknownBlock(id))?;
        if self.window(src_window).is_some_and(Window::is_detached) {
            return Err(SessionError::Detached(src_window));
        }
        self.tab_mut(src_tab)
            .ok_or(SessionError::UnknownTab(src_tab))?
            .close_block(id)?;
        let window = self.alloc_window_id();
        let tab = self.alloc_tab_id();
        let mut w = Window::new(window);
        w.tabs.push(Tab::new(tab, DETACHED_TAB_NAME, id));
        w.active_tab = Some(tab);
        w.detached = Some(Detached {
            origin: Some(src_tab),
        });
        self.windows.push(w);
        Ok(NewWindow {
            window,
            tab,
            block: id,
        })
    }

    /// Where [`Session::dock_block`] would put detached block `id`: its origin tab if that still
    /// exists in a normal window and takes blocks, else `fallback` under the same conditions.
    /// `None` if neither fits (or the block is not detached).
    pub fn dock_target(&self, id: BlockId, fallback: Option<TabId>) -> Option<TabId> {
        let w = self.window(self.detached_window_of(id)?)?;
        let fits = |t: TabId| {
            self.detached_window_of_tab(t).is_none() && self.tab(t).is_some_and(Tab::holds_blocks)
        };
        w.detached
            .and_then(|d| d.origin)
            .filter(|t| fits(*t))
            .or(fallback.filter(|t| fits(*t)))
    }

    /// Docks detached block `id` back into a tab (see [`Session::dock_target`]; `area`/`gap`:
    /// the block area of that tab, for placing it) and removes its window. The block is focused
    /// and the tab becomes the active tab of its window. If no tab fits (e.g. no normal window
    /// is left), the detached window becomes a normal window instead. Returns the tab.
    pub fn dock_block(
        &mut self,
        id: BlockId,
        fallback: Option<TabId>,
        area: Rect,
        gap: f32,
    ) -> Result<TabId, SessionError> {
        let w = self
            .detached_window_of(id)
            .ok_or(SessionError::NotDetached(id))?;
        match self.dock_target(id, fallback) {
            Some(tab) => {
                self.move_block_to_tab(id, tab, area, gap)?;
                Ok(tab)
            }
            None => {
                let win = self.window_mut(w).ok_or(SessionError::UnknownWindow(w))?;
                win.detached = None;
                win.active_tab.ok_or(SessionError::UnknownBlock(id))
            }
        }
    }

    /// For a session that holds only detached windows (the program ended with nothing but detached windows
    /// open): the first one becomes a normal window with one tab, the blocks of all others are docked into
    /// that tab, and the tab is arranged automatically for `area` ([`Session::auto_arrange_tab`]). The
    /// window has no bounds, so the UI gives it its default size. Returns the tab, `None` if the session is
    /// empty or has a normal window (then nothing changes).
    pub fn attach_all_detached(&mut self, area: Rect, gap: f32) -> Option<TabId> {
        if self.windows.is_empty() || self.windows.iter().any(|w| !w.is_detached()) {
            return None;
        }
        let ids: Vec<WindowId> = self.windows.iter().map(|w| w.id).collect();
        let base = self.window_mut(ids[0])?;
        base.detached = None;
        base.bounds = None;
        let tab = base
            .active_tab
            .or_else(|| base.tabs.first().map(|t| t.id))?;
        let others: Vec<BlockId> = ids[1..]
            .iter()
            .filter_map(|w| self.window(*w))
            .flat_map(|w| w.tabs.iter().flat_map(|t| t.blocks()))
            .collect();
        for b in others {
            // Each move removes the emptied detached window.
            let _ = self.move_block_to_tab(b, tab, area, gap);
        }
        let _ = self.auto_arrange_tab(tab, crate::geom::Size::new(area.w, area.h));
        Some(tab)
    }

    /// Moves a tab out of its window into a new normal window (a tab dropped outside all
    /// windows). If the source window ends up without tabs it is removed. Returns the new
    /// window and the removed one.
    pub fn move_tab_to_new_window(
        &mut self,
        tab: TabId,
    ) -> Result<(WindowId, Option<WindowId>), SessionError> {
        let src = self
            .window_of_tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?;
        self.ensure_not_detached(tab)?;
        let moved = self
            .window_mut(src)
            .ok_or(SessionError::UnknownWindow(src))?
            .close_tab(tab)?;
        let window = self.alloc_window_id();
        let mut w = Window::new(window);
        w.add_tab(moved, true)?;
        self.windows.push(w);
        let src_empty = self.window(src).is_some_and(|w| w.tabs.is_empty());
        if src_empty {
            self.windows.retain(|w| w.id != src);
            return Ok((window, Some(src)));
        }
        Ok((window, None))
    }
}

#[cfg(test)]
mod tests {
    use crate::layout::{Direction, DropZone};
    use crate::session::Problem;
    use crate::spec::BlockSpec;
    use crate::*;

    fn term() -> BlockSpec {
        BlockSpec::terminal("pwsh")
    }

    fn area() -> Rect {
        Rect::new(0.0, 0.0, 1000.0, 800.0)
    }

    /// One window, one tab with blocks a | b.
    fn setup() -> (Session, NewWindow, BlockId) {
        let mut s = Session::new();
        let nw = s.new_window(None, term());
        let b = s.split_block(nw.block, Direction::Right, term()).unwrap();
        (s, nw, b)
    }

    #[test]
    fn detach_moves_the_block_into_a_slim_window() {
        let (mut s, nw, b) = setup();
        let d = s.detach_block(b).unwrap();
        assert!(s.is_valid());
        assert_eq!(d.block, b);
        assert_eq!(s.detached_window_of(b), Some(d.window));
        assert_eq!(s.detached_window_of(nw.block), None);
        let w = s.window(d.window).unwrap();
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.tabs[0].blocks(), vec![b]);
        assert_eq!(w.tabs[0].focused, Some(b));
        assert_eq!(w.detached.and_then(|x| x.origin), Some(nw.tab));
        // The source tab keeps its other block, still active; the spec is untouched.
        assert_eq!(s.tab(nw.tab).unwrap().blocks(), vec![nw.block]);
        assert_eq!(s.window(nw.window).unwrap().active_tab, Some(nw.tab));
        assert_eq!(s.spec(b), Some(&term()));
        // Not twice.
        assert_eq!(s.detach_block(b), Err(SessionError::Detached(d.window)));
    }

    #[test]
    fn detaching_the_last_block_leaves_an_empty_tab() {
        let mut s = Session::new();
        let nw = s.new_window(None, term());
        s.detach_block(nw.block).unwrap();
        assert!(s.is_valid());
        assert!(s.tab(nw.tab).unwrap().is_empty());
        assert_eq!(s.windows.len(), 2);
    }

    #[test]
    fn a_detached_window_takes_no_more_blocks_or_tabs() {
        let (mut s, nw, b) = setup();
        let d = s.detach_block(b).unwrap();
        let err = Err(SessionError::Detached(d.window));
        assert_eq!(s.split_block(b, Direction::Right, term()).map(|_| ()), err);
        assert_eq!(
            s.add_block_balanced(d.tab, term(), area(), 4.0).map(|_| ()),
            err
        );
        assert_eq!(s.add_tab(d.window, None, term(), true).map(|_| ()), err);
        assert_eq!(s.open_settings_tab(d.window, "S").map(|_| ()), err);
        assert_eq!(s.move_block(nw.block, b, DropZone::Left), err);
        assert_eq!(s.move_block(nw.block, b, DropZone::Center), err);
        assert_eq!(s.move_block_to_tab(nw.block, d.tab, area(), 4.0), err);
        assert_eq!(s.move_tab_to_window(nw.tab, d.window, 0).map(|_| ()), err);
        assert_eq!(s.move_tab_to_window(d.tab, nw.window, 0).map(|_| ()), err);
        assert_eq!(s.move_tab_to_new_window(d.tab).map(|_| ()), err);
        // Nothing changed.
        assert!(s.is_valid());
        assert_eq!(s.tab(d.tab).unwrap().blocks(), vec![b]);
        assert_eq!(s.tab(nw.tab).unwrap().blocks(), vec![nw.block]);
    }

    #[test]
    fn only_detached_windows_become_one_window_with_one_tab() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let b = s.split_block(a.block, Direction::Right, term()).unwrap();
        let c = s.split_block(a.block, Direction::Down, term()).unwrap();
        let db = s.detach_block(b).unwrap();
        let dc = s.detach_block(c).unwrap();
        // A normal window is left: nothing changes.
        assert!(s.attach_all_detached(area(), 4.0).is_none());
        assert_eq!(s.windows.len(), 3);
        s.close_window(a.window).unwrap();
        let tab = s.attach_all_detached(area(), 4.0).expect("attached");
        assert_eq!(s.windows.len(), 1);
        let w = &s.windows[0];
        assert!(!w.is_detached() && w.bounds.is_none());
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.tabs[0].id, tab);
        let mut blocks = w.tabs[0].blocks();
        blocks.sort();
        assert_eq!(blocks, vec![db.block, dc.block]);
        assert!(s.window(db.window).is_some() && s.window(dc.window).is_none());
        // Nothing to do any more (and for an empty session).
        assert!(s.attach_all_detached(area(), 4.0).is_none());
        assert!(Session::new().attach_all_detached(area(), 4.0).is_none());
    }

    #[test]
    fn dock_returns_to_the_origin_tab() {
        let (mut s, nw, b) = setup();
        let (t2, _) = s.add_tab(nw.window, None, term(), true).unwrap();
        let d = s.detach_block(b).unwrap();
        assert_eq!(s.dock_target(b, Some(t2)), Some(nw.tab));
        assert_eq!(s.dock_block(b, Some(t2), area(), 4.0), Ok(nw.tab));
        assert!(s.is_valid());
        assert!(s.window(d.window).is_none());
        assert_eq!(s.windows.len(), 1);
        let t = s.tab(nw.tab).unwrap();
        assert_eq!(t.blocks().len(), 2);
        assert_eq!(t.focused, Some(b));
        // The origin tab became the active one again.
        assert_eq!(s.window(nw.window).unwrap().active_tab, Some(nw.tab));
        assert_eq!(s.detached_window_of(b), None);
        assert_eq!(
            s.dock_block(b, None, area(), 4.0),
            Err(SessionError::NotDetached(b))
        );
    }

    #[test]
    fn dock_without_origin_uses_the_fallback_or_becomes_a_window() {
        let (mut s, nw, b) = setup();
        let (t2, _) = s.add_tab(nw.window, None, term(), false).unwrap();
        s.detach_block(b).unwrap();
        s.close_tab(nw.tab).unwrap();
        // The origin is gone: the fallback (e.g. the active tab of the last focused window).
        assert_eq!(s.dock_target(b, Some(t2)), Some(t2));
        assert_eq!(s.dock_block(b, Some(t2), area(), 4.0), Ok(t2));
        assert_eq!(s.tab(t2).unwrap().blocks().len(), 2);
        assert!(s.is_valid());

        // No normal window left: the detached window turns into a normal one.
        let d = s.detach_block(b).unwrap();
        s.close_window(nw.window).unwrap();
        assert_eq!(s.dock_target(b, None), None);
        assert_eq!(s.dock_block(b, None, area(), 4.0), Ok(d.tab));
        let w = s.window(d.window).unwrap();
        assert!(!w.is_detached());
        assert_eq!(w.tabs[0].name, "Tab 1");
        assert!(s.is_valid());
    }

    #[test]
    fn dock_skips_the_settings_tab_and_detached_tabs() {
        let (mut s, nw, b) = setup();
        let (settings, _) = s.open_settings_tab(nw.window, "Einstellungen").unwrap();
        let d = s.detach_block(b).unwrap();
        let other = s.detach_block(nw.block).unwrap();
        // Origin still there (empty but holds blocks).
        assert_eq!(s.dock_target(b, Some(settings)), Some(nw.tab));
        s.close_tab(nw.tab).unwrap();
        assert_eq!(s.dock_target(b, Some(settings)), None);
        assert_eq!(s.dock_target(b, Some(other.tab)), None);
        assert_eq!(s.dock_target(b, Some(d.tab)), None);
    }

    #[test]
    fn moving_the_block_out_removes_the_detached_window() {
        let (mut s, nw, b) = setup();
        let d = s.detach_block(b).unwrap();
        s.move_block(b, nw.block, DropZone::Bottom).unwrap();
        assert!(s.window(d.window).is_none());
        assert_eq!(s.tab(nw.tab).unwrap().blocks(), vec![nw.block, b]);
        assert!(s.is_valid());

        let d = s.detach_block(b).unwrap();
        let (t2, _) = s.add_tab(nw.window, None, term(), false).unwrap();
        s.move_block_to_tab(b, t2, area(), 4.0).unwrap();
        assert!(s.window(d.window).is_none());
        assert!(s.tab(t2).unwrap().contains(b));
        assert_eq!(s.window(nw.window).unwrap().active_tab, Some(t2));
        assert!(s.is_valid());
    }

    #[test]
    fn swapping_from_a_detached_window_keeps_it() {
        let (mut s, nw, b) = setup();
        let d = s.detach_block(b).unwrap();
        s.move_block(b, nw.block, DropZone::Center).unwrap();
        // The other block is now the detached one.
        assert_eq!(s.detached_window_of(nw.block), Some(d.window));
        assert_eq!(s.tab(nw.tab).unwrap().blocks(), vec![b]);
        assert!(s.is_valid());
    }

    #[test]
    fn closing_a_detached_block_closes_its_window() {
        let (mut s, nw, b) = setup();
        let d = s.detach_block(b).unwrap();
        let closed = s.close_block(b).unwrap();
        assert_eq!(closed.blocks, vec![b]);
        assert_eq!(closed.window, Some(d.window));
        assert_eq!(closed.tab, Some(d.tab));
        assert!(s.window(d.window).is_none());
        assert!(s.is_valid());
        // A normal block: tab and window stay.
        let closed = s.close_block(nw.block).unwrap();
        assert_eq!((closed.tab, closed.window), (None, None));
        assert_eq!(s.windows.len(), 1);
    }

    #[test]
    fn tab_into_a_new_window() {
        let (mut s, nw, _) = setup();
        let (t2, b2) = s.add_tab(nw.window, Some("Zwei"), term(), true).unwrap();
        let (w2, gone) = s.move_tab_to_new_window(t2).unwrap();
        assert_eq!(gone, None);
        let w = s.window(w2).unwrap();
        assert!(!w.is_detached());
        assert_eq!(w.active_tab, Some(t2));
        assert_eq!(s.locate_block(b2), Some((w2, t2)));
        assert_eq!(s.window(nw.window).unwrap().active_tab, Some(nw.tab));
        assert!(s.is_valid());
        // The last tab of a window: the old window goes.
        let (w3, gone) = s.move_tab_to_new_window(nw.tab).unwrap();
        assert_eq!(gone, Some(nw.window));
        assert_eq!(s.windows.len(), 2);
        assert!(s.window(w3).is_some());
        assert!(s.is_valid());
    }

    #[test]
    fn round_trip_and_old_files() {
        let (mut s, _, b) = setup();
        s.detach_block(b).unwrap();
        let json = serde_json::to_string(&s).unwrap();
        let back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        assert!(back.detached_window_of(b).is_some());
        // Files from an older version have no `detached` field; normal windows do not write it.
        let (plain, _, _) = setup();
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("detached"));
        let back: Session = serde_json::from_str(&json).unwrap();
        assert!(back.windows.iter().all(|w| !w.is_detached()));
    }

    #[test]
    fn repair_fixes_broken_detached_windows() {
        // Two blocks in a detached window: becomes a normal window, nothing lost.
        let (mut s, nw, _) = setup();
        s.windows[0].detached = Some(Detached::default());
        let problems = s.repair();
        assert_eq!(problems, vec![Problem::BadDetachedWindow(nw.window)]);
        assert!(!s.windows[0].is_detached());
        assert!(s.is_valid());

        // A detached window whose block lost its spec: removed.
        let (mut s, _, b) = setup();
        let d = s.detach_block(b).unwrap();
        s.blocks.remove(&b);
        let problems = s.repair();
        assert!(problems.contains(&Problem::BlockWithoutSpec(b)));
        assert!(problems.contains(&Problem::EmptyWindow(d.window)));
        assert!(s.window(d.window).is_none());
        assert!(s.is_valid());

        // A settings tab in a detached window is dropped.
        let (mut s, nw, b) = setup();
        let d = s.detach_block(b).unwrap();
        let t = s.alloc_tab_id();
        s.window_mut(d.window)
            .unwrap()
            .tabs
            .push(Tab::empty(t, "S", TabKind::Settings));
        let problems = s.repair();
        assert_eq!(problems, vec![Problem::BadDetachedWindow(d.window)]);
        assert!(s.window(d.window).unwrap().is_detached());
        assert_eq!(s.window(d.window).unwrap().tabs.len(), 1);
        assert!(s.is_valid());
        let _ = nw;
    }
}
