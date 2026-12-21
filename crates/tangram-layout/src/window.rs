//! A window: an ordered list of tabs, one of them active.

use crate::ids::{TabId, WindowId};
use crate::tab::{Tab, TabKind};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Errors of window operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowError {
    /// No tab with this id in the window.
    UnknownTab(TabId),
    /// A tab with this id is already in the window.
    DuplicateTab(TabId),
    /// A tab index is out of range.
    InvalidIndex(usize),
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownTab(id) => write!(f, "tab {id} is not in the window"),
            Self::DuplicateTab(id) => write!(f, "tab {id} is already in the window"),
            Self::InvalidIndex(i) => write!(f, "tab index {i} is out of range"),
        }
    }
}

impl std::error::Error for WindowError {}

/// A window. `active_tab` is `None` only while `tabs` is empty (the app then closes the
/// window). Workspaces (named groups of tabs) can later be added as a layer between window
/// and tabs; nothing here depends on there being none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// Identifier, unique in the whole session.
    pub id: WindowId,
    /// The tabs, in the order of the tab bar.
    pub tabs: Vec<Tab>,
    /// The tab that is shown; `None` only while there are no tabs.
    #[serde(default)]
    pub active_tab: Option<TabId>,
    /// Where the window was on the screen, for restoring it; `None` = not known (yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<WindowBounds>,
    /// Set for the slim window of a detached block: exactly one tab holding exactly
    /// one block, no tab bar. `None` for normal windows (and in files from an older version).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached: Option<Detached>,
}

/// What a detached window remembers about where its block came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detached {
    /// The tab the block was detached from; docking returns it there if the tab still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<TabId>,
}

/// Position and size of a window on the screen, as the UI reports them (egui: points).
/// The crate only stores the numbers; checking that they still fit a screen is up to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowBounds {
    /// Outer top-left corner (including the frame).
    pub x: f32,
    /// Outer top edge.
    pub y: f32,
    /// Inner size (content area).
    pub width: f32,
    /// Inner height.
    pub height: f32,
    /// Size of one point in physical pixels when the numbers were taken (0 = unknown).
    #[serde(default)]
    pub scale: f32,
    /// The window was maximized (`x`..`height` are then its last normal bounds).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maximized: bool,
}

impl Window {
    /// A window without tabs.
    pub fn new(id: WindowId) -> Self {
        Self {
            id,
            tabs: Vec::new(),
            active_tab: None,
            bounds: None,
            detached: None,
        }
    }

    /// This is the slim window of a detached block.
    pub fn is_detached(&self) -> bool {
        self.detached.is_some()
    }

    /// The tab with this id.
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// The tab with this id, for changing.
    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Position of the tab in the tab bar.
    pub fn tab_index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// The tab that is shown.
    pub fn active(&self) -> Option<&Tab> {
        self.tab(self.active_tab?)
    }

    /// The tab that is shown, for changing.
    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        let id = self.active_tab?;
        self.tab_mut(id)
    }

    /// The settings tab of this window, if it has one.
    pub fn settings_tab(&self) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|t| t.kind == TabKind::Settings)
            .map(|t| t.id)
    }

    /// Appends a tab; `activate` makes it the active one (the first tab always becomes active).
    pub fn add_tab(&mut self, tab: Tab, activate: bool) -> Result<(), WindowError> {
        let len = self.tabs.len();
        self.insert_tab(len, tab, activate)
    }

    /// Inserts a tab at `index` (clamped to the end).
    pub fn insert_tab(
        &mut self,
        index: usize,
        tab: Tab,
        activate: bool,
    ) -> Result<(), WindowError> {
        if self.tab(tab.id).is_some() {
            return Err(WindowError::DuplicateTab(tab.id));
        }
        let id = tab.id;
        let index = index.min(self.tabs.len());
        self.tabs.insert(index, tab);
        if activate || self.active_tab.is_none() {
            self.active_tab = Some(id);
        }
        Ok(())
    }

    /// Removes a tab and returns it. If it was active, the tab that moves into its place (the
    /// next one, or the previous one for the last tab) becomes active.
    pub fn close_tab(&mut self, id: TabId) -> Result<Tab, WindowError> {
        let index = self.tab_index(id).ok_or(WindowError::UnknownTab(id))?;
        let tab = self.tabs.remove(index);
        if self.active_tab == Some(id) {
            self.active_tab = self
                .tabs
                .get(index)
                .or_else(|| self.tabs.last())
                .map(|t| t.id);
        }
        Ok(tab)
    }

    /// Gives the tab a new name.
    pub fn rename_tab(&mut self, id: TabId, name: impl Into<String>) -> Result<(), WindowError> {
        self.tab_mut(id).ok_or(WindowError::UnknownTab(id))?.name = name.into();
        Ok(())
    }

    /// Sets (or clears, with `None`) the colour and symbol of a tab.
    pub fn set_tab_style(
        &mut self,
        id: TabId,
        color: Option<[u8; 3]>,
        icon: Option<String>,
    ) -> Result<(), WindowError> {
        let tab = self.tab_mut(id).ok_or(WindowError::UnknownTab(id))?;
        tab.color = color;
        tab.icon = icon;
        Ok(())
    }

    /// Makes the tab the shown one.
    pub fn activate(&mut self, id: TabId) -> Result<(), WindowError> {
        if self.tab(id).is_none() {
            return Err(WindowError::UnknownTab(id));
        }
        self.active_tab = Some(id);
        Ok(())
    }

    /// Activates the tab with the 1-based `number`. Returns it, `None` if there is no such tab.
    pub fn activate_number(&mut self, number: usize) -> Option<TabId> {
        let id = self.tabs.get(number.checked_sub(1)?)?.id;
        self.active_tab = Some(id);
        Some(id)
    }

    /// Activates the next tab, wrapping around. Returns it (`None` if the window has no tabs).
    pub fn next_tab(&mut self) -> Option<TabId> {
        self.step_tab(1)
    }

    /// Activates the previous tab, wrapping around.
    pub fn prev_tab(&mut self) -> Option<TabId> {
        self.step_tab(-1)
    }

    fn step_tab(&mut self, delta: isize) -> Option<TabId> {
        let len = self.tabs.len() as isize;
        if len == 0 {
            return None;
        }
        let cur = self
            .active_tab
            .and_then(|a| self.tab_index(a))
            .map_or(0, |i| i as isize);
        let next = (cur + delta).rem_euclid(len) as usize;
        let id = self.tabs.get(next)?.id;
        self.active_tab = Some(id);
        Some(id)
    }

    /// Reorders tabs: the tab at index `from` ends up at index `to` (both in the current list;
    /// `to` is the final position). The active tab is unchanged.
    pub fn move_tab(&mut self, from: usize, to: usize) -> Result<(), WindowError> {
        let len = self.tabs.len();
        if from >= len {
            return Err(WindowError::InvalidIndex(from));
        }
        if to >= len {
            return Err(WindowError::InvalidIndex(to));
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        Ok(())
    }

    /// Repairs `active_tab` and drops duplicate tab ids (keeps the first); returns the ids of
    /// the removed duplicates.
    pub fn sanitize(&mut self) -> Vec<TabId> {
        let mut seen = std::collections::HashSet::new();
        let mut removed = Vec::new();
        self.tabs.retain(|t| {
            if seen.insert(t.id) {
                true
            } else {
                removed.push(t.id);
                false
            }
        });
        let valid = self.active_tab.is_some_and(|a| self.tab(a).is_some());
        if !valid {
            self.active_tab = self.tabs.first().map(|t| t.id);
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::BlockId;

    fn tab(n: u64) -> Tab {
        Tab::new(TabId(n), format!("T{n}"), BlockId(n * 10))
    }

    fn window(n: u64) -> Window {
        let mut w = Window::new(WindowId(1));
        for i in 1..=n {
            w.add_tab(tab(i), false).unwrap();
        }
        w
    }

    fn ids(w: &Window) -> Vec<u64> {
        w.tabs.iter().map(|t| t.id.0).collect()
    }

    #[test]
    fn bounds_are_optional_in_files() {
        // Files written before the field existed still load.
        let old = r#"{"id":1,"tabs":[],"active_tab":null}"#;
        let w: Window = serde_json::from_str(old).unwrap();
        assert_eq!(w.bounds, None);
        // Without bounds nothing is written.
        let j = serde_json::to_string(&Window::new(WindowId(2))).unwrap();
        assert!(!j.contains("bounds"), "{j}");
        let mut w = Window::new(WindowId(3));
        w.bounds = Some(WindowBounds {
            x: -8.0,
            y: 20.5,
            width: 1100.0,
            height: 700.0,
            scale: 1.5,
            maximized: true,
        });
        let j = serde_json::to_string(&w).unwrap();
        assert_eq!(serde_json::from_str::<Window>(&j).unwrap(), w);
        // `scale` and `maximized` may be missing.
        let b: WindowBounds =
            serde_json::from_str(r#"{"x":1,"y":2,"width":300,"height":200}"#).unwrap();
        assert_eq!((b.scale, b.maximized), (0.0, false));
    }

    #[test]
    fn first_tab_becomes_active() {
        let w = window(3);
        assert_eq!(w.active_tab, Some(TabId(1)));
        assert_eq!(w.active().map(|t| t.id), Some(TabId(1)));
        let mut w = window(2);
        w.add_tab(tab(3), true).unwrap();
        assert_eq!(w.active_tab, Some(TabId(3)));
        assert_eq!(
            w.add_tab(tab(3), true),
            Err(WindowError::DuplicateTab(TabId(3)))
        );
    }

    #[test]
    fn insert_at_index_clamps() {
        let mut w = window(2);
        w.insert_tab(1, tab(3), false).unwrap();
        assert_eq!(ids(&w), vec![1, 3, 2]);
        w.insert_tab(99, tab(4), false).unwrap();
        assert_eq!(ids(&w), vec![1, 3, 2, 4]);
    }

    #[test]
    fn close_active_picks_neighbour() {
        let mut w = window(3);
        w.activate(TabId(2)).unwrap();
        w.close_tab(TabId(2)).unwrap();
        assert_eq!(w.active_tab, Some(TabId(3)));
        w.close_tab(TabId(3)).unwrap();
        assert_eq!(w.active_tab, Some(TabId(1)));
    }

    #[test]
    fn close_inactive_keeps_active() {
        let mut w = window(3);
        w.activate(TabId(3)).unwrap();
        w.close_tab(TabId(1)).unwrap();
        assert_eq!(w.active_tab, Some(TabId(3)));
        assert_eq!(
            w.close_tab(TabId(1)).unwrap_err(),
            WindowError::UnknownTab(TabId(1))
        );
    }

    #[test]
    fn close_last_tab_leaves_empty_window() {
        let mut w = window(1);
        let t = w.close_tab(TabId(1)).unwrap();
        assert_eq!(t.id, TabId(1));
        assert!(w.tabs.is_empty());
        assert_eq!(w.active_tab, None);
        assert!(w.active().is_none());
        assert_eq!(w.next_tab(), None);
        assert_eq!(w.prev_tab(), None);
        assert_eq!(w.activate_number(1), None);
    }

    #[test]
    fn rename() {
        let mut w = window(2);
        w.rename_tab(TabId(2), "build").unwrap();
        assert_eq!(w.tab(TabId(2)).map(|t| t.name.as_str()), Some("build"));
        assert_eq!(
            w.rename_tab(TabId(9), "x"),
            Err(WindowError::UnknownTab(TabId(9)))
        );
    }

    #[test]
    fn navigation_wraps() {
        let mut w = window(3);
        assert_eq!(w.next_tab(), Some(TabId(2)));
        assert_eq!(w.next_tab(), Some(TabId(3)));
        assert_eq!(w.next_tab(), Some(TabId(1)));
        assert_eq!(w.prev_tab(), Some(TabId(3)));
        assert_eq!(w.activate_number(2), Some(TabId(2)));
        assert_eq!(w.activate_number(0), None);
        assert_eq!(w.activate_number(4), None);
        assert_eq!(w.active_tab, Some(TabId(2)));
        // Single tab wraps onto itself.
        let mut s = window(1);
        assert_eq!(s.next_tab(), Some(TabId(1)));
        assert_eq!(s.prev_tab(), Some(TabId(1)));
    }

    #[test]
    fn move_tab_reorders() {
        let mut w = window(4);
        w.activate(TabId(2)).unwrap();
        w.move_tab(0, 2).unwrap();
        assert_eq!(ids(&w), vec![2, 3, 1, 4]);
        w.move_tab(3, 0).unwrap();
        assert_eq!(ids(&w), vec![4, 2, 3, 1]);
        w.move_tab(1, 1).unwrap();
        assert_eq!(ids(&w), vec![4, 2, 3, 1]);
        assert_eq!(w.active_tab, Some(TabId(2)));
        assert_eq!(w.move_tab(4, 0), Err(WindowError::InvalidIndex(4)));
        assert_eq!(w.move_tab(0, 4), Err(WindowError::InvalidIndex(4)));
        assert_eq!(ids(&w), vec![4, 2, 3, 1]);
    }

    #[test]
    fn sanitize_window() {
        let mut w = window(2);
        w.tabs.push(tab(2));
        w.active_tab = Some(TabId(77));
        assert_eq!(w.sanitize(), vec![TabId(2)]);
        assert_eq!(ids(&w), vec![1, 2]);
        assert_eq!(w.active_tab, Some(TabId(1)));
        assert!(w.sanitize().is_empty());
    }
}
