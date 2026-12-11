//! Where a block opened from the connections block goes.
//!
//! - From the status bar popup or a connections block in a tab (also the settings tab): the active tab of that
//!   window, or its last tab with blocks (`opening::target`).
//! - From a detached connections block (its slim window takes no other blocks): a choice of the open tabs of all
//!   normal windows, named by window and tab ([`TabChoice`]); the chosen tab gets the block and its window comes to
//!   the front.
//!
//! What opens is a new terminal on a connection or a block attached to a durable session ([`OpenWhat`]).

use eframe::egui;
use tangram_layout::{BlockSpec, Session, TabId, WindowId};
use tangram_ssh::ConnectionKey;

use tangram_i18n::{Text, t};

use crate::connview::Target;

/// What a block opened from the connections block shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OpenWhat {
    /// A new terminal on the connection.
    Target(Target),
    /// A block attached to durable session `id` of connection `key` (opened by `name`).
    Session {
        name: String,
        key: ConnectionKey,
        id: String,
    },
    /// One block per target: many connections at once (all with a tag, or all matches of the picker).
    All { targets: Vec<Target> },
    /// A block of this spec that opens in a tab of its connection ("in tabs", `opening.rs`): the choice is
    /// among the tabs that already show that connection.
    Spec(Box<BlockSpec>),
}

/// One tab of the choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TabDest {
    pub window: WindowId,
    /// The tab; `None`: a new tab of the window (only the choice of a group offers it).
    pub tab: Option<TabId>,
    /// The name of the window's active tab: the window is named like its title bar ("Window “Build”").
    pub window_tab: Option<String>,
    /// The window's number, only when two windows would read the same ("Window 2 “Tab 1”").
    pub window_number: Option<usize>,
    /// The tab's name ("Tab 3" when it has none).
    pub tab_label: String,
    /// The active tab of its window.
    pub active: bool,
}

impl TabDest {
    /// The window as its title bar names it (by its active tab): "Window “Build”".
    pub fn window_label(&self) -> Text {
        match (&self.window_tab, self.window_number) {
            (Some(tab), Some(n)) => t::tabs::window_numbered_named(n, tab),
            (Some(tab), None) => t::tabs::window_named(tab),
            (None, Some(n)) => t::tabs::window_numbered(n),
            (None, None) => t::tabs::window(),
        }
    }

    /// The whole name: "Window “Build” – Logs".
    #[cfg(test)]
    pub fn text(&self) -> String {
        let window = self.window_label().resolve_in(tangram_i18n::Lang::De);
        format!("{window} – {}", self.tab_label)
    }
}

/// A tab's name; "Tab N" when it has none ("Tab" is the same word in both languages, docs/glossar.md).
fn tab_name(name: &str, index: usize) -> String {
    let name = name.trim();
    if name.is_empty() {
        format!("Tab {}", index + 1)
    } else {
        name.to_owned()
    }
}

/// The tabs a block can go to: every tab that holds blocks in every normal (not detached) window, windows and
/// tabs in their order.
pub(crate) fn tab_dests(session: &Session) -> Vec<TabDest> {
    dests(session, None)
}

/// The choice among `tabs` (block tabs of window `win`) for a block that opens in a tab of its connection.
pub(crate) fn dests_among(session: &Session, win: WindowId, tabs: &[TabId]) -> Vec<TabDest> {
    let mut out = dests(session, Some(win));
    out.retain(|d| d.tab.is_some_and(|t| tabs.contains(&t)));
    out
}

/// The choice for opening a group: the tabs of window `win` that hold blocks, and "Neuer Tab" last. Empty if
/// `win` is no normal window.
pub(crate) fn group_dests(session: &Session, win: WindowId) -> Vec<TabDest> {
    let mut out = dests(session, Some(win));
    if let Some(first) = out.first().cloned() {
        out.push(TabDest {
            tab: None,
            tab_label: String::new(),
            active: false,
            ..first
        });
    } else if let Some(d) = window_dest(session, win) {
        out.push(d);
    }
    out
}

/// The "new tab" entry of a window that has no tab holding blocks (so no entry to copy the names from).
fn window_dest(session: &Session, win: WindowId) -> Option<TabDest> {
    let windows: Vec<&tangram_layout::Window> = session
        .windows
        .iter()
        .filter(|w| !w.is_detached())
        .collect();
    let n = windows.iter().position(|w| w.id == win)?;
    let base = window_bases(&windows);
    Some(TabDest {
        window: win,
        tab: None,
        window_tab: base[n].clone(),
        window_number: (base.iter().filter(|b| **b == base[n]).count() > 1).then_some(n + 1),
        tab_label: String::new(),
        active: false,
    })
}

/// Each window named like its title bar: by its active tab.
fn window_bases(windows: &[&tangram_layout::Window]) -> Vec<Option<String>> {
    windows
        .iter()
        .map(|w| {
            w.tabs
                .iter()
                .enumerate()
                .find(|(_, t)| Some(t.id) == w.active_tab)
                .map(|(i, t)| tab_name(&t.name, i))
        })
        .collect()
}

/// The tabs that hold blocks in the normal windows (only in `only`, if set).
fn dests(session: &Session, only: Option<WindowId>) -> Vec<TabDest> {
    let windows: Vec<&tangram_layout::Window> = session
        .windows
        .iter()
        .filter(|w| !w.is_detached())
        .collect();
    let base = window_bases(&windows);
    let mut out = Vec::new();
    for (n, w) in windows.iter().enumerate() {
        if only.is_some_and(|o| o != w.id) {
            continue;
        }
        let window_number = (base.iter().filter(|b| **b == base[n]).count() > 1).then_some(n + 1);
        for (k, t) in w.tabs.iter().enumerate() {
            if !t.holds_blocks() {
                continue;
            }
            out.push(TabDest {
                window: w.id,
                tab: Some(t.id),
                window_tab: base[n].clone(),
                window_number,
                tab_label: tab_name(&t.name, k),
                active: w.active_tab == Some(t.id),
            });
        }
    }
    out
}

/// The open choice of a tab in a detached connections block.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TabChoice {
    pub what: OpenWhat,
    pub tabs: Vec<TabDest>,
    /// Index into `tabs`.
    pub cursor: usize,
    /// First row shown (the list scrolls).
    pub first: usize,
}

/// The answer of the choice to a key.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ChoiceKey {
    /// Used (moved), or not for the choice.
    None,
    /// Closed without choosing.
    Cancel,
    /// This tab was chosen.
    Chosen(TabDest),
}

impl TabChoice {
    /// The choice starts on the first active tab.
    pub fn new(what: OpenWhat, tabs: Vec<TabDest>) -> Self {
        let cursor = tabs.iter().position(|t| t.active).unwrap_or(0);
        Self {
            what,
            tabs,
            cursor,
            first: 0,
        }
    }

    /// The choice of a group starts on "Neuer Tab" (the last entry): the existing blocks of a tab stay as they are
    /// unless the user picks that tab (the blocks of the tab are arranged anew).
    pub fn new_group(what: OpenWhat, tabs: Vec<TabDest>) -> Self {
        let cursor = tabs.len().saturating_sub(1);
        Self {
            what,
            tabs,
            cursor,
            first: 0,
        }
    }

    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> ChoiceKey {
        let n = self.tabs.len();
        match key {
            egui::Key::Escape => return ChoiceKey::Cancel,
            egui::Key::Enter | egui::Key::Space => {
                return self
                    .tabs
                    .get(self.cursor)
                    .cloned()
                    .map_or(ChoiceKey::None, ChoiceKey::Chosen);
            }
            egui::Key::ArrowDown | egui::Key::Tab if !mods.shift && n > 0 => {
                self.cursor = (self.cursor + 1) % n;
            }
            egui::Key::ArrowUp | egui::Key::Tab if n > 0 => {
                self.cursor = (self.cursor + n - 1) % n;
            }
            egui::Key::Home => self.cursor = 0,
            egui::Key::End => self.cursor = n.saturating_sub(1),
            _ => {}
        }
        ChoiceKey::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::{BlockSpec, Rect as LRect};

    /// Window 1 ("Build", "Tab 2" active), window 2 ("Tab 1"), and a detached block.
    fn session_with_tabs() -> (Session, Vec<TabId>, WindowId) {
        let mut s = Session::new();
        let first = s.new_window(Some("Build"), BlockSpec::connections());
        let (t2, _) = s
            .add_tab(first.window, None, BlockSpec::connections(), true)
            .unwrap();
        let second = s.new_window(None, BlockSpec::connections());
        let area = LRect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        };
        let extra = s
            .add_block_balanced(t2, BlockSpec::connections(), area, 4.0)
            .unwrap();
        let detached = s.detach_block(extra).unwrap();
        (s, vec![first.tab, t2, second.tab], detached.window)
    }

    #[test]
    fn the_choice_lists_the_tabs_of_normal_windows_by_window_and_tab() {
        let (s, tabs, detached) = session_with_tabs();
        let d = tab_dests(&s);
        let names: Vec<String> = d.iter().map(TabDest::text).collect();
        assert_eq!(
            names,
            vec![
                "Fenster „Tab 2“ – Build",
                "Fenster „Tab 2“ – Tab 2",
                "Fenster „Tab 1“ – Tab 1"
            ]
        );
        assert!(d.iter().all(|t| t.window != detached));
        assert_eq!(
            d.iter().map(|t| t.tab).collect::<Vec<_>>(),
            tabs.iter().copied().map(Some).collect::<Vec<_>>()
        );
        assert_eq!(
            d.iter().map(|t| t.active).collect::<Vec<_>>(),
            vec![false, true, true]
        );
        // The cursor starts on an active tab.
        let c = TabChoice::new(OpenWhat::Target(Target::Local(String::new())), d);
        assert_eq!(c.cursor, 1);
    }

    #[test]
    fn windows_that_read_the_same_are_numbered() {
        let mut s = Session::new();
        s.new_window(None, BlockSpec::connections());
        s.new_window(None, BlockSpec::connections());
        let names: Vec<String> = tab_dests(&s).iter().map(TabDest::text).collect();
        assert_eq!(
            names,
            vec!["Fenster 1 „Tab 1“ – Tab 1", "Fenster 2 „Tab 1“ – Tab 1"]
        );
    }

    #[test]
    fn the_choice_of_a_group_offers_the_tabs_of_one_window_and_a_new_tab() {
        let (s, tabs, _) = session_with_tabs();
        let win = s.window_of_tab(tabs[1]).unwrap();
        let d = group_dests(&s, win);
        assert_eq!(d.len(), 3, "two tabs of the first window and a new tab");
        assert_eq!(d[0].tab, Some(tabs[0]));
        assert_eq!(d[1].tab, Some(tabs[1]));
        assert_eq!(d[2].tab, None);
        assert!(d.iter().all(|t| t.window == win));
        let c = TabChoice::new_group(OpenWhat::All { targets: vec![] }, d);
        assert_eq!(c.cursor, 2, "starts on the new tab");
        // A window with only a settings tab still offers a new tab.
        let mut s = Session::new();
        let w = s.new_window(None, BlockSpec::connections());
        s.open_settings_tab(w.window, "Einstellungen").unwrap();
        let only_new = group_dests(&Session::new(), w.window);
        assert!(only_new.is_empty(), "an unknown window offers nothing");
    }

    #[test]
    fn the_settings_tab_is_no_destination() {
        let mut s = Session::new();
        let w = s.new_window(None, BlockSpec::connections());
        s.open_settings_tab(w.window, "Einstellungen").unwrap();
        let d = tab_dests(&s);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].tab, Some(w.tab));
        assert!(!d[0].active);
        assert_eq!(d[0].text(), "Fenster „Einstellungen“ – Tab 1");
    }

    #[test]
    fn keys_move_choose_and_cancel() {
        let (s, ..) = session_with_tabs();
        let mut c = TabChoice::new(
            OpenWhat::Target(Target::Local(String::new())),
            tab_dests(&s),
        );
        c.cursor = 0;
        let none = egui::Modifiers::NONE;
        assert_eq!(c.key(egui::Key::ArrowUp, none), ChoiceKey::None);
        assert_eq!(c.cursor, 2, "wraps around");
        assert_eq!(c.key(egui::Key::ArrowDown, none), ChoiceKey::None);
        assert_eq!(c.cursor, 0);
        assert_eq!(c.key(egui::Key::ArrowDown, none), ChoiceKey::None);
        match c.key(egui::Key::Enter, none) {
            ChoiceKey::Chosen(t) => assert_eq!(t.tab_label, "Tab 2"),
            other => panic!("{other:?}"),
        }
        assert_eq!(c.key(egui::Key::Escape, none), ChoiceKey::Cancel);
        let mut empty = TabChoice::new(OpenWhat::Target(Target::Local(String::new())), vec![]);
        assert_eq!(empty.key(egui::Key::Enter, none), ChoiceKey::None);
        assert_eq!(empty.key(egui::Key::ArrowDown, none), ChoiceKey::None);
    }
}
