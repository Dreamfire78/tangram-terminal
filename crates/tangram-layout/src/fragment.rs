//! Parts of a session for "save workspace" / "save tab": a [`Session`] that holds one window (or one
//! tab) of another session with its blocks, and putting such a part back into a session under new IDs.
//!
//! The part is an ordinary [`Session`], so it is stored with the same serialisation as the restored
//! state (no second format for layouts). What only makes sense while the program runs is left out:
//! the settings tab, and the attachment to a running durable session, which is kept only as the session to take
//! up again when the block connects (`resume`).

use std::collections::HashMap;

use crate::ids::{BlockId, TabId, WindowId};
use crate::layout::{Layout, Node};
use crate::session::{Session, SessionError};
use crate::spec::BlockSpec;
use crate::tab::{Tab, TabKind};
use crate::window::{Detached, Window};

/// The windows and blocks a part brought into a session ([`Session::import_windows`],
/// [`Session::import_tab`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Imported {
    /// The new normal windows (for a tab: none).
    pub windows: Vec<WindowId>,
    /// The new tab (only [`Session::import_tab`]).
    pub tab: Option<TabId>,
    /// The new detached windows, in the order of the part.
    pub detached: Vec<WindowId>,
    /// Every new block, in window and tab order.
    pub blocks: Vec<BlockId>,
}

impl Session {
    /// A part holding window `window` for "save workspace": its block tabs (not the settings tab) and the
    /// detached windows whose block came from one of them, with the specs of all their blocks. `None` if
    /// the window is unknown, detached, or has no block tab.
    pub fn export_window(&self, window: WindowId) -> Option<Session> {
        let w = self.window(window).filter(|w| !w.is_detached())?;
        let mut main = w.clone();
        main.tabs.retain(|t| t.kind == TabKind::Blocks);
        if main.tabs.is_empty() {
            return None;
        }
        if main.active_tab.is_none_or(|a| main.tab(a).is_none()) {
            main.active_tab = main.tabs.first().map(|t| t.id);
        }
        let tabs: Vec<TabId> = main.tabs.iter().map(|t| t.id).collect();
        Some(self.part_of(main, &tabs))
    }

    /// A part holding tab `tab` for "save tab": one window with just that tab (the window's bounds are
    /// kept but not used when loading) and the specs of the blocks shown in it. Blocks of the tab that
    /// are detached right now stay out: a saved tab is what the tab shows. `None` if the tab is unknown,
    /// the settings tab, or in a detached window.
    pub fn export_tab(&self, tab: TabId) -> Option<Session> {
        let w = self.window(self.window_of_tab(tab)?)?;
        if w.is_detached() {
            return None;
        }
        let t = w.tab(tab).filter(|t| t.kind == TabKind::Blocks)?;
        let mut main = Window::new(w.id);
        main.bounds = w.bounds;
        main.tabs.push(t.clone());
        main.active_tab = Some(tab);
        Some(self.part_of(main, &[]))
    }

    /// The part with `main` and the detached windows of `tabs`, with the specs of their blocks.
    fn part_of(&self, main: Window, tabs: &[TabId]) -> Session {
        let mut part = Session::new();
        part.next_id = self.next_id;
        let detached = self.windows.iter().filter(|w| {
            w.detached
                .and_then(|d| d.origin)
                .is_some_and(|o| tabs.contains(&o))
        });
        part.windows.push(main);
        part.windows.extend(detached.cloned());
        for w in &part.windows {
            for t in &w.tabs {
                for b in t.blocks() {
                    if let Some(spec) = self.spec(b) {
                        part.blocks.insert(b, saved_spec(spec));
                    }
                }
            }
        }
        part
    }

    /// Adds all windows of `part` to this session under new IDs: the normal windows and the detached
    /// windows (whose origin tab is mapped to the new tab). `part` should have passed
    /// [`Session::repair`]; blocks without a spec are left out of their layout. Durable sessions are not
    /// attached directly, only remembered to be taken up again (`resume`).
    pub fn import_windows(&mut self, part: &Session) -> Imported {
        let ids = self.new_ids(part);
        let mut out = Imported::default();
        for w in &part.windows {
            let Some(nw) = ids.window(w, &part.blocks) else {
                continue;
            };
            if nw.is_detached() {
                out.detached.push(nw.id);
            } else {
                out.windows.push(nw.id);
            }
            out.blocks.extend(nw.tabs.iter().flat_map(Tab::blocks));
            self.windows.push(nw);
        }
        self.take_specs(part, &ids, &out.blocks);
        out
    }

    /// Adds the first tab of the first normal window of `part` to `window` (as its last tab, activated
    /// if `activate`) under new IDs, with the detached windows that came from that tab. Errors: the
    /// window is unknown or detached, or `part` has no tab.
    pub fn import_tab(
        &mut self,
        window: WindowId,
        part: &Session,
        activate: bool,
    ) -> Result<Imported, SessionError> {
        let w = self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        if w.is_detached() {
            return Err(SessionError::Detached(window));
        }
        let source = part
            .windows
            .iter()
            .filter(|w| !w.is_detached())
            .find_map(|w| w.tabs.iter().find(|t| t.kind == TabKind::Blocks))
            .ok_or(SessionError::UnknownWindow(window))?;
        let ids = self.new_ids(part);
        let tab = ids.tab(source, &part.blocks);
        let tab_id = tab.id;
        let mut out = Imported {
            tab: Some(tab_id),
            ..Imported::default()
        };
        out.blocks.extend(tab.blocks());
        self.window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?
            .add_tab(tab, activate)?;
        for d in part.windows.iter().filter(|d| {
            d.detached
                .and_then(|x| x.origin)
                .is_some_and(|o| o == source.id)
        }) {
            if let Some(nw) = ids.window(d, &part.blocks) {
                out.detached.push(nw.id);
                out.blocks.extend(nw.tabs.iter().flat_map(Tab::blocks));
                self.windows.push(nw);
            }
        }
        self.take_specs(part, &ids, &out.blocks);
        Ok(out)
    }

    /// New IDs of this session for every window, tab and block of `part`, all allocated before
    /// anything is renamed (one pass, so a new ID never meets an old one of the same kind).
    fn new_ids(&mut self, part: &Session) -> IdMap {
        let mut ids = IdMap::default();
        for w in &part.windows {
            ids.windows.insert(w.id, self.alloc_window_id());
            for t in &w.tabs {
                ids.tabs.insert(t.id, self.alloc_tab_id());
                for b in t.blocks() {
                    if let std::collections::hash_map::Entry::Vacant(e) = ids.blocks.entry(b) {
                        e.insert(self.alloc_block_id());
                    }
                }
            }
        }
        ids
    }

    /// Copies the specs of the imported blocks (`new`: their new IDs) from `part`.
    fn take_specs(&mut self, part: &Session, ids: &IdMap, new: &[BlockId]) {
        for (old, spec) in &part.blocks {
            if let Some(n) = ids.blocks.get(old).filter(|n| new.contains(n)) {
                self.blocks.insert(*n, saved_spec(spec));
            }
        }
    }
}

/// What a spec keeps in a saved part: the link to a running durable session becomes the session to take up
/// again (`resume`), which the program only uses if the session is free; a block never attaches to it directly
/// (two blocks must never attach to the same one; loading a part twice would do that).
fn saved_spec(spec: &BlockSpec) -> BlockSpec {
    let mut spec = spec.clone();
    if let BlockSpec::Terminal {
        durable, resume, ..
    } = &mut spec
        && let Some(d) = durable.take()
    {
        *resume = Some(d);
    }
    spec
}

/// Old → new IDs of one import.
#[derive(Default)]
struct IdMap {
    windows: HashMap<WindowId, WindowId>,
    tabs: HashMap<TabId, TabId>,
    blocks: HashMap<BlockId, BlockId>,
}

impl IdMap {
    /// Window `w` under its new IDs; `None` if it has no tab left. A detached window whose origin tab
    /// is not part of the import keeps no origin (docking then uses the active tab).
    fn window(
        &self,
        w: &Window,
        specs: &std::collections::BTreeMap<BlockId, BlockSpec>,
    ) -> Option<Window> {
        let id = *self.windows.get(&w.id)?;
        let mut nw = Window::new(id);
        nw.bounds = w.bounds;
        nw.tabs = w.tabs.iter().map(|t| self.tab(t, specs)).collect();
        nw.active_tab = w.active_tab.and_then(|t| self.tabs.get(&t).copied());
        nw.detached = w.detached.map(|d| Detached {
            origin: d.origin.and_then(|o| self.tabs.get(&o).copied()),
        });
        nw.sanitize();
        if nw.is_detached() && nw.tabs.iter().all(Tab::is_empty) {
            return None;
        }
        (!nw.tabs.is_empty()).then_some(nw)
    }

    /// Tab `t` under its new IDs (allocated by [`Session::new_ids`]); blocks without a spec are left
    /// out.
    fn tab(&self, t: &Tab, specs: &std::collections::BTreeMap<BlockId, BlockSpec>) -> Tab {
        let id = self.tabs.get(&t.id).copied().unwrap_or(t.id);
        let mut nt = t.clone();
        nt.id = id;
        nt.layout = match t.layout.root() {
            Some(root) => match self.node(root, specs) {
                Some(n) => Layout::from_root(n),
                None => Layout::default(),
            },
            None => Layout::default(),
        };
        nt.focused = t.focused.and_then(|b| self.blocks.get(&b).copied());
        nt.magnified = t.magnified.and_then(|b| self.blocks.get(&b).copied());
        nt.sanitize();
        nt
    }

    /// A layout tree under the new block IDs; a leaf without spec drops out (its sibling takes the place
    /// of the split).
    fn node(
        &self,
        n: &Node,
        specs: &std::collections::BTreeMap<BlockId, BlockSpec>,
    ) -> Option<Node> {
        match n {
            Node::Leaf(b) => specs
                .contains_key(b)
                .then(|| self.blocks.get(b).map(|n| Node::Leaf(*n)))
                .flatten(),
            Node::Split {
                axis,
                ratio,
                first,
                second,
            } => match (self.node(first, specs), self.node(second, specs)) {
                (Some(a), Some(b)) => Some(Node::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(a),
                    second: Box::new(b),
                }),
                (a, b) => a.or(b),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Axis, Direction};
    use crate::spec::{Connection, DurableRef};
    use crate::window::WindowBounds;

    fn ssh(name: &str) -> BlockSpec {
        let mut s = BlockSpec::terminal("");
        if let BlockSpec::Terminal {
            connection,
            durable,
            ..
        } = &mut s
        {
            *connection = Connection::Ssh { name: name.into() };
            *durable = Some(DurableRef { id: "d-1".into() });
        }
        s
    }

    /// A window with two tabs (one split), a settings tab and a detached block of its first tab;
    /// plus a second window that must stay out of every part.
    fn sample() -> (Session, WindowId, TabId, TabId) {
        let mut s = Session::new();
        let nw = s.new_window(Some("Build"), BlockSpec::terminal("pwsh"));
        let right = s
            .split_block(nw.block, Direction::Right, ssh("web"))
            .unwrap();
        let below = s
            .split_block(right, Direction::Down, BlockSpec::system())
            .unwrap();
        let (t2, _) = s
            .add_tab(nw.window, Some("Logs"), BlockSpec::directory("C:\\"), true)
            .unwrap();
        s.open_settings_tab(nw.window, "Settings").unwrap();
        s.window_mut(nw.window).unwrap().active_tab = Some(t2);
        s.detach_block(below).unwrap();
        s.window_mut(nw.window).unwrap().bounds = Some(WindowBounds {
            x: 10.0,
            y: 20.0,
            width: 800.0,
            height: 600.0,
            scale: 1.0,
            maximized: false,
        });
        s.new_window(None, BlockSpec::terminal("cmd"));
        (s, nw.window, nw.tab, t2)
    }

    type Shape = Vec<(String, Vec<BlockSpec>, Option<usize>)>;

    /// The shape of a window's block tabs, independent of IDs: per tab its name, the specs in layout
    /// order and which one is focused.
    fn shape(s: &Session, w: &Window) -> Shape {
        w.tabs
            .iter()
            .filter(|t| t.kind == TabKind::Blocks)
            .map(|t| {
                let leaves = t.layout.leaves();
                let specs = leaves.iter().map(|b| s.spec(*b).unwrap().clone()).collect();
                let focus = t.focused.and_then(|f| leaves.iter().position(|b| *b == f));
                (t.name.clone(), specs, focus)
            })
            .collect()
    }

    fn saved_shape(s: &Session, w: &Window) -> Shape {
        shape(s, w)
            .into_iter()
            .map(|(n, specs, f)| (n, specs.iter().map(saved_spec).collect(), f))
            .collect()
    }

    #[test]
    fn a_window_goes_into_a_part_and_comes_back_under_new_ids() {
        let (s, w, _, _) = sample();
        let part = s.export_window(w).unwrap();
        assert!(part.is_valid(), "{:?}", part.validate());
        // The settings tab and the other window stay out; the detached block comes along.
        assert_eq!(part.windows.len(), 2);
        assert_eq!(part.windows[0].tabs.len(), 2);
        assert!(part.windows[1].is_detached());
        assert_eq!(part.blocks.len(), 4);
        // No link to a running durable session is saved, only the session to take up again.
        assert!(part.blocks.values().all(|b| !matches!(
            b,
            BlockSpec::Terminal {
                durable: Some(_),
                ..
            }
        )));
        assert!(part.blocks.values().any(|b| matches!(
            b,
            BlockSpec::Terminal {
                resume: Some(r),
                ..
            } if r.id == "d-1"
        )));

        // Through the file format, into a session whose IDs overlap the saved ones.
        let json = serde_json::to_string(&part).unwrap();
        let mut back: Session = serde_json::from_str(&json).unwrap();
        assert!(back.repair().is_empty());
        let (mut target, _, _, _) = sample();
        let before = target.windows.len();
        let imported = target.import_windows(&back);
        assert!(target.is_valid(), "{:?}", target.validate());
        assert_eq!(imported.windows.len(), 1);
        assert_eq!(imported.detached.len(), 1);
        assert_eq!(imported.blocks.len(), 4);
        assert_eq!(target.windows.len(), before + 2);

        let new_main = target.window(imported.windows[0]).unwrap();
        let old_main = s.window(w).unwrap();
        assert_eq!(shape(&target, new_main), saved_shape(&s, old_main));
        assert_eq!(new_main.bounds, old_main.bounds);
        assert_eq!(
            new_main
                .active_tab
                .and_then(|t| new_main.tab(t))
                .unwrap()
                .name,
            "Logs"
        );
        // The detached window points at the new copy of its origin tab.
        let d = target.window(imported.detached[0]).unwrap();
        let origin = d.detached.unwrap().origin.unwrap();
        assert_eq!(target.window_of_tab(origin), Some(imported.windows[0]));
        // Loading twice gives two independent copies.
        let again = target.import_windows(&back);
        assert!(target.is_valid());
        assert!(again.blocks.iter().all(|b| !imported.blocks.contains(b)));
    }

    #[test]
    fn a_tab_goes_into_another_window() {
        let (s, _, first, _) = sample();
        let part = s.export_tab(first).unwrap();
        assert!(part.is_valid(), "{:?}", part.validate());
        assert_eq!(part.windows[0].tabs.len(), 1);
        assert_eq!(part.windows.len(), 1, "no detached block of the tab");
        assert_eq!(part.blocks.len(), 2, "only the blocks shown in the tab");

        let (mut target, _, _, _) = sample();
        let other = target.windows.last().unwrap().id;
        let tabs_before = target.window(other).unwrap().tabs.len();
        let imported = target.import_tab(other, &part, true).unwrap();
        assert!(target.is_valid(), "{:?}", target.validate());
        let win = target.window(other).unwrap();
        assert_eq!(win.tabs.len(), tabs_before + 1);
        assert_eq!(win.active_tab, imported.tab);
        let tab = win.tab(imported.tab.unwrap()).unwrap();
        assert_eq!(tab.name, "Build");
        assert_eq!(tab.blocks().len(), 2);
        assert!(imported.detached.is_empty());
        assert_eq!(imported.blocks.len(), 2);
    }

    #[test]
    fn a_tab_part_with_a_detached_window_still_loads_it() {
        // Not written by "save tab" any more, but a hand-made file may hold one: it comes along.
        let (s, w, first, _) = sample();
        let mut part = s.export_window(w).unwrap();
        part.windows[0].tabs.retain(|t| t.id == first);
        part.windows[0].active_tab = Some(first);
        let (mut target, _, _, _) = sample();
        let other = target.windows.last().unwrap().id;
        let imported = target.import_tab(other, &part, true).unwrap();
        assert!(target.is_valid(), "{:?}", target.validate());
        assert_eq!(imported.detached.len(), 1);
        let d = target.window(imported.detached[0]).unwrap();
        assert_eq!(d.detached.unwrap().origin, imported.tab);
    }

    #[test]
    fn settings_tabs_and_detached_windows_are_no_parts() {
        let (s, w, _, _) = sample();
        let settings = s
            .window(w)
            .unwrap()
            .tabs
            .iter()
            .find(|t| t.kind == TabKind::Settings)
            .unwrap()
            .id;
        assert!(s.export_tab(settings).is_none());
        let d = s.windows.iter().find(|x| x.is_detached()).unwrap();
        assert!(s.export_window(d.id).is_none());
        assert!(s.export_tab(d.tabs[0].id).is_none());
        // Import into a detached window is refused.
        let part = s.export_window(w).unwrap();
        let mut t = s.clone();
        assert_eq!(
            t.import_tab(d.id, &part, true),
            Err(SessionError::Detached(d.id))
        );
    }

    #[test]
    fn an_older_part_with_unknown_things_loads() {
        // Written by another version: unknown fields, an unknown block kind, no `next_id`, a block
        // without spec in the layout.
        let json = r#"{
            "version": 1,
            "future_field": {"x": 1},
            "windows": [{
                "id": 3, "active_tab": 4, "colour": "red",
                "tabs": [{"id": 4, "name": "Alt", "layout": {"root": {"split": {
                    "axis": "horizontal", "ratio": 0.5,
                    "first": {"leaf": 5},
                    "second": {"split": {"axis": "vertical", "ratio": 0.3,
                        "first": {"leaf": 6}, "second": {"leaf": 7}}}}}},
                    "focused": 6}]
            }],
            "blocks": [
                {"id": 5, "spec": {"type": "terminal", "profile": "pwsh", "shiny": true}},
                {"id": 6, "spec": {"type": "hologram", "beam": 3}}
            ]
        }"#;
        let mut part: Session = serde_json::from_str(json).unwrap();
        part.repair();
        assert!(part.is_valid());
        let mut target = Session::new();
        target.new_window(None, BlockSpec::terminal(""));
        let imported = target.import_windows(&part);
        assert!(target.is_valid(), "{:?}", target.validate());
        let w = target.window(imported.windows[0]).unwrap();
        assert_eq!(w.tabs[0].name, "Alt");
        let specs: Vec<_> = w.tabs[0]
            .blocks()
            .iter()
            .map(|b| target.spec(*b).unwrap().clone())
            .collect();
        assert_eq!(specs, vec![BlockSpec::terminal("pwsh"), BlockSpec::Unknown]);
    }

    #[test]
    fn a_leaf_without_spec_gives_its_place_to_the_sibling() {
        let ids = IdMap {
            blocks: [(BlockId(1), BlockId(10)), (BlockId(2), BlockId(11))]
                .into_iter()
                .collect(),
            ..IdMap::default()
        };
        let specs = [(BlockId(2), BlockSpec::terminal(""))]
            .into_iter()
            .collect();
        let tree = Node::Split {
            axis: Axis::Horizontal,
            ratio: 0.5,
            first: Box::new(Node::Leaf(BlockId(1))),
            second: Box::new(Node::Leaf(BlockId(2))),
        };
        assert_eq!(ids.node(&tree, &specs), Some(Node::Leaf(BlockId(11))));
    }
}
