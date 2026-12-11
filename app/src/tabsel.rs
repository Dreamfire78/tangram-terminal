//! Several tabs selected at once (Ctrl+click in the tab bar) and what works on them: "Blöcke auf
//! Tabs verteilen" (one tab per connection), "Tabs zusammenfassen" and the button "Verbindungen
//! auf Tabs verteilen" of the connections block (all blocks of the window, detached ones too).
//!
//! The selection belongs to one window and is never saved. The active tab always belongs to it
//! (a settings tab never does); it ends as soon as the active tab changes in any other way than a
//! Ctrl+click (a click on a tab, a key, a drop).

use eframe::egui::{self, Rect, ViewportCommand};
use tangram_i18n::t;
use tangram_layout::{BlockId, Regrouped, TabId, Window, WindowId};

use crate::app::TangramApp;

/// A tile area in the layout's units.
fn to_layout_size(r: Rect) -> tangram_layout::Size {
    tangram_layout::Size::new(r.width(), r.height())
}

/// The tabs picked with Ctrl+click besides the active tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TabSelection {
    /// Picked tabs (not the active one), in the order they were picked.
    extra: Vec<TabId>,
    /// The active tab when the selection was last changed.
    active: Option<TabId>,
}

impl TabSelection {
    /// Ctrl+click on `tab` (`active`: the active tab of the window): picks it or takes it out. The
    /// active tab and tabs without blocks cannot be picked or taken out.
    pub fn toggle(&mut self, window: &Window, tab: TabId) {
        self.sync(window);
        let picks = window.tab(tab).is_some_and(|t| t.holds_blocks());
        if !picks || window.active_tab == Some(tab) {
            return;
        }
        if let Some(i) = self.extra.iter().position(|t| *t == tab) {
            self.extra.remove(i);
        } else {
            self.extra.push(tab);
        }
    }

    pub fn clear(&mut self) {
        self.extra.clear();
    }

    /// Once per frame: the selection ends when the active tab changed; tabs that are gone drop out.
    pub fn sync(&mut self, window: &Window) {
        if self.active != window.active_tab {
            self.extra.clear();
            self.active = window.active_tab;
        }
        self.extra.retain(|t| {
            window.tab(*t).is_some_and(|x| x.holds_blocks()) && window.active_tab != Some(*t)
        });
    }

    /// Whether `tab` is selected (the active tab is, unless it is a settings tab).
    pub fn contains(&self, window: &Window, tab: TabId) -> bool {
        self.tabs(window).contains(&tab)
    }

    /// The selected tabs in tab order: the active tab (if it holds blocks) and the picked ones.
    pub fn tabs(&self, window: &Window) -> Vec<TabId> {
        window
            .tabs
            .iter()
            .filter(|t| t.holds_blocks())
            .filter(|t| window.active_tab == Some(t.id) || self.extra.contains(&t.id))
            .map(|t| t.id)
            .collect()
    }

    /// More than the active tab is selected (the tab bar marks the selection then).
    pub fn is_multi(&self, window: &Window) -> bool {
        self.tabs(window).len() > 1
    }

    /// The tabs "Blöcke auf Tabs verteilen" from the context menu of `tab` works on: the selection
    /// if `tab` belongs to it, else just `tab`.
    pub fn distribute_targets(&self, window: &Window, tab: TabId) -> Vec<TabId> {
        let sel = self.tabs(window);
        if sel.contains(&tab) { sel } else { vec![tab] }
    }

    /// Whether the context menu of `tab` offers "Tabs zusammenfassen": two or more tabs are
    /// selected and `tab` is one of them.
    pub fn can_merge(&self, window: &Window, tab: TabId) -> bool {
        let sel = self.tabs(window);
        sel.len() >= 2 && sel.contains(&tab)
    }
}

impl TangramApp {
    /// The name of the tab for everything on this machine ("Lokal", like the chip of local blocks),
    /// in the language of the moment (stored as the tab's name).
    pub(crate) fn local_tab_name() -> String {
        t::block::local().resolve()
    }

    /// The tile area of window `wid` (last frame), for arranging its tabs.
    fn tile_area_of(&self, wid: WindowId, fallback: Rect) -> Rect {
        self.win_state(wid)
            .map(|w| w.hit.area)
            .filter(|a| a.is_positive())
            .unwrap_or(fallback)
    }

    /// "Blöcke auf Tabs verteilen" for tabs `tabs` of the window being drawn (`area`: its tile area).
    pub(crate) fn distribute_tabs(&mut self, tabs: &[TabId], area: Rect) {
        let wid = self.win.id;
        let r = self.session.distribute_blocks(
            wid,
            tabs,
            &Self::local_tab_name(),
            to_layout_size(area),
        );
        self.after_regroup(wid, r.ok());
    }

    /// "Tabs zusammenfassen" for tabs `tabs` of the window being drawn.
    pub(crate) fn merge_tabs(&mut self, tabs: &[TabId], area: Rect) {
        let wid = self.win.id;
        let r = self.session.merge_tabs(wid, tabs, to_layout_size(area));
        self.after_regroup(wid, r.ok());
    }

    /// Action `tab:distribute`: the selected tabs of the window being drawn.
    pub(crate) fn distribute_selected(&mut self, area: Rect) {
        let Some(w) = self.session.window(self.win.id) else {
            return;
        };
        let tabs = self.win.tab_selection.tabs(w);
        self.distribute_tabs(&tabs, area);
    }

    /// Action `tab:merge`: the selected tabs of the window being drawn (two or more).
    pub(crate) fn merge_selected(&mut self, area: Rect) {
        let Some(w) = self.session.window(self.win.id) else {
            return;
        };
        let tabs = self.win.tab_selection.tabs(w);
        self.merge_tabs(&tabs, area);
    }

    /// The normal window a connections view belongs to: the window of block `block`, or for a
    /// detached block the window it was detached from (if that is gone: the last focused normal
    /// window); without a block (the status bar popup) the window being drawn.
    fn home_window_of(&self, block: Option<BlockId>) -> Option<WindowId> {
        let wid = block
            .and_then(|b| self.session.locate_block(b))
            .map_or(self.win.id, |(w, _)| w);
        if !self.window_is_detached(wid) {
            return Some(wid);
        }
        let origin = self
            .session
            .window(wid)
            .and_then(|w| w.detached)
            .and_then(|d| d.origin)
            .and_then(|t| self.session.window_of_tab(t))
            .filter(|w| !self.window_is_detached(*w));
        origin.or_else(|| {
            self.fallback_tab()
                .and_then(|t| self.session.window_of_tab(t))
        })
    }

    /// Whether the button "Verbindungen auf Tabs verteilen" of a connections view has something to do:
    /// its window holds a block (also a detached one).
    pub(crate) fn can_spread_connections(&self, block: Option<BlockId>) -> bool {
        let Some(wid) = self.home_window_of(block) else {
            return false;
        };
        let in_tabs = self
            .session
            .window(wid)
            .is_some_and(|w| w.tabs.iter().any(|t| !t.is_empty()));
        in_tabs || !self.session.detached_blocks_of(wid).is_empty()
    }

    /// Button "Verbindungen auf Tabs verteilen" of connections view `block`: all blocks of its window
    /// (and those detached from it) go into one tab per connection; other windows stay as they are.
    pub(crate) fn spread_connections(
        &mut self,
        ctx: &egui::Context,
        block: Option<BlockId>,
        area: Rect,
    ) {
        let Some(wid) = self.home_window_of(block) else {
            return;
        };
        let area = self.tile_area_of(wid, area);
        let r = self
            .session
            .distribute_window(wid, &Self::local_tab_name(), to_layout_size(area));
        let changed = r.as_ref().is_ok_and(|r| !r.is_empty());
        self.after_regroup(wid, r.ok());
        if changed
            && wid != self.win.id
            && let Some(ws) = self.win_state(wid)
        {
            ctx.send_viewport_cmd_to(ws.viewport, ViewportCommand::Focus);
        }
    }

    /// After an operation on window `wid`: the selection ends, state that pointed at removed tabs is
    /// dropped, the tab bar shows the active tab.
    fn after_regroup(&mut self, wid: WindowId, r: Option<Regrouped>) {
        let Some(r) = r.filter(|r| !r.is_empty()) else {
            return;
        };
        if let Some(ws) = self.win_state_mut(wid) {
            ws.tab_selection.clear();
            ws.scroll_to_active = true;
            ws.text_targets = None;
            if ws
                .rename
                .as_ref()
                .is_some_and(|x| r.closed.contains(&x.tab))
            {
                ws.rename = None;
            }
            if ws
                .icon_pick
                .as_ref()
                .is_some_and(|x| r.closed.contains(&x.tab))
            {
                ws.icon_pick = None;
            }
            if ws.last_blocks_tab.is_some_and(|t| r.closed.contains(&t)) {
                ws.last_blocks_tab = None;
            }
        }
        (self.waker)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::{BlockSpec, Session};

    /// A window with tabs 1, 2, 3 (blocks) and the settings tab; tab 1 is active.
    fn window() -> (Session, WindowId, Vec<TabId>) {
        let mut s = Session::new();
        let nw = s.new_window(None, BlockSpec::terminal(""));
        let mut tabs = vec![nw.tab];
        for _ in 0..2 {
            let (t, _) = s
                .add_tab(nw.window, None, BlockSpec::terminal(""), false)
                .unwrap();
            tabs.push(t);
        }
        let (set, _) = s.open_settings_tab(nw.window, "Settings").unwrap();
        s.window_mut(nw.window).unwrap().activate(nw.tab).unwrap();
        tabs.push(set);
        (s, nw.window, tabs)
    }

    #[test]
    fn ctrl_click_picks_tabs_and_the_active_one_always_belongs() {
        let (s, w, t) = window();
        let win = s.window(w).unwrap();
        let mut sel = TabSelection::default();
        sel.sync(win);
        assert_eq!(sel.tabs(win), vec![t[0]]);
        assert!(!sel.is_multi(win));
        sel.toggle(win, t[2]);
        assert_eq!(sel.tabs(win), vec![t[0], t[2]]);
        assert!(sel.is_multi(win));
        // The active tab and the settings tab cannot be taken out or picked.
        sel.toggle(win, t[0]);
        sel.toggle(win, t[3]);
        assert_eq!(sel.tabs(win), vec![t[0], t[2]]);
        sel.toggle(win, t[1]);
        assert_eq!(sel.tabs(win), vec![t[0], t[1], t[2]]);
        sel.toggle(win, t[2]);
        assert_eq!(sel.tabs(win), vec![t[0], t[1]]);
    }

    #[test]
    fn the_selection_ends_when_the_active_tab_changes() {
        let (mut s, w, t) = window();
        let mut sel = TabSelection::default();
        sel.toggle(s.window(w).unwrap(), t[1]);
        assert!(sel.is_multi(s.window(w).unwrap()));
        s.window_mut(w).unwrap().activate(t[2]).unwrap();
        sel.sync(s.window(w).unwrap());
        assert_eq!(sel.tabs(s.window(w).unwrap()), vec![t[2]]);
        // The settings tab active: nothing is selected until tabs are picked.
        s.window_mut(w).unwrap().activate(t[3]).unwrap();
        let win = s.window(w).unwrap();
        sel.sync(win);
        assert!(sel.tabs(win).is_empty());
        sel.toggle(win, t[0]);
        assert_eq!(sel.tabs(win), vec![t[0]]);
        // A closed tab drops out.
        let mut s2 = s.clone();
        s2.close_tab(t[0]).unwrap();
        let win = s2.window(w).unwrap();
        sel.sync(win);
        assert!(sel.tabs(win).is_empty());
    }

    #[test]
    fn menu_targets() {
        let (s, w, t) = window();
        let win = s.window(w).unwrap();
        let mut sel = TabSelection::default();
        sel.toggle(win, t[1]);
        assert_eq!(sel.distribute_targets(win, t[1]), vec![t[0], t[1]]);
        assert_eq!(sel.distribute_targets(win, t[2]), vec![t[2]]);
        assert!(sel.can_merge(win, t[0]));
        assert!(!sel.can_merge(win, t[2]), "not part of the selection");
        sel.clear();
        assert!(!sel.can_merge(win, t[0]));
        assert!(sel.contains(win, t[0]) && !sel.contains(win, t[1]));
    }
}
