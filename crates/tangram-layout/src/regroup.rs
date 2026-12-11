//! Moving the blocks of several tabs at once: "distribute blocks onto tabs" (one new tab per
//! connection, [`BlockPlace`]) and "merge tabs" (all blocks into the first tab).
//!
//! Only places change: every block keeps its id and spec, so whatever runs in it (shell,
//! connection, view) goes on. Tabs that lose their blocks are removed; the blocks of each
//! resulting tab are arranged automatically ([`crate::arrange`]).

use crate::arrange::{BlockClass, arrange};
use crate::geom::Size;
use crate::ids::{BlockId, TabId, WindowId};
use crate::place::BlockPlace;
use crate::session::{Session, SessionError};
use crate::spec::BlockSpec;
use crate::tab::{Tab, TabKind};

/// What [`Session::distribute_blocks`], [`Session::distribute_window`] and
/// [`Session::merge_tabs`] did. All empty: nothing changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Regrouped {
    /// The tabs that hold the blocks now: the new tabs in order, or the target of a merge.
    pub tabs: Vec<TabId>,
    /// Tabs that were removed (all their blocks went elsewhere).
    pub closed: Vec<TabId>,
    /// Detached windows whose blocks came back into the window (removed).
    pub docked: Vec<WindowId>,
}

impl Regrouped {
    /// Nothing changed.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty() && self.closed.is_empty() && self.docked.is_empty()
    }
}

/// A detached block that belongs to a window, with the tab it was detached from (`None`: its
/// origin is unknown or gone).
type Homed = (BlockId, Option<TabId>);

impl Session {
    /// The detached blocks that belong to normal window `window`: those whose origin tab is in
    /// it, and those whose origin tab is unknown or gone (they belong to the window the action
    /// comes from). Blocks detached from another normal window are not included.
    pub fn detached_blocks_of(&self, window: WindowId) -> Vec<(BlockId, Option<TabId>)> {
        let mut out = Vec::new();
        for w in self.windows.iter().filter(|w| w.is_detached()) {
            let origin = w.detached.and_then(|d| d.origin);
            let home = origin.and_then(|t| {
                self.window_of_tab(t)
                    .filter(|h| self.window(*h).is_some_and(|x| !x.is_detached()))
            });
            let origin = match home {
                Some(h) if h == window => origin,
                Some(_) => continue,
                None => None,
            };
            for t in &w.tabs {
                out.extend(t.blocks().into_iter().map(|b| (b, origin)));
            }
        }
        out
    }

    /// "Distribute blocks onto tabs" for the tabs `tabs` of `window` (others, settings tabs and
    /// tabs of other windows are ignored): the blocks of these tabs go into new tabs, one per
    /// connection ([`BlockSpec::place`]): first one named `local_name` for everything on this
    /// machine, then one per connection named after it, in the order the connections first
    /// appear (tab order, then layout order). The new tabs take the place of the first of these
    /// tabs, which are all removed; each new tab is arranged for `area`. If the active tab was
    /// among them, the new tab with its focused block becomes active (with that block focused).
    /// A block still detached from one of these tabs docks into the new tab of its connection
    /// later. No blocks: nothing changes.
    pub fn distribute_blocks(
        &mut self,
        window: WindowId,
        tabs: &[TabId],
        local_name: &str,
        area: Size,
    ) -> Result<Regrouped, SessionError> {
        self.regroup(window, tabs, &[], local_name, area)
    }

    /// "Distribute connections onto tabs" (button of the connections block): like
    /// [`Session::distribute_blocks`] for all tabs of `window`, and the blocks detached from it
    /// ([`Session::detached_blocks_of`]) come back and are distributed with them. Other normal
    /// windows are not touched.
    pub fn distribute_window(
        &mut self,
        window: WindowId,
        local_name: &str,
        area: Size,
    ) -> Result<Regrouped, SessionError> {
        let tabs: Vec<TabId> = self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        let detached = self.detached_blocks_of(window);
        self.regroup(window, &tabs, &detached, local_name, area)
    }

    /// "Merge tabs": the blocks of the tabs `tabs` of `window` (others, settings tabs and tabs of
    /// other windows are ignored) all go into the first of them in tab order, which keeps its
    /// name, colour and symbol and is arranged for `area`; the others are removed. The target
    /// becomes active if the active tab was among them (keeping that tab's focused block). Blocks
    /// detached from the removed tabs dock into the target later.
    /// Fewer than two such tabs: nothing changes.
    pub fn merge_tabs(
        &mut self,
        window: WindowId,
        tabs: &[TabId],
        area: Size,
    ) -> Result<Regrouped, SessionError> {
        let sources = self.block_tabs_of(window, tabs)?;
        let [target, rest @ ..] = sources.as_slice() else {
            return Ok(Regrouped::default());
        };
        if rest.is_empty() {
            return Ok(Regrouped::default());
        }
        let blocks: Vec<BlockId> = sources
            .iter()
            .filter_map(|t| self.tab(*t))
            .flat_map(Tab::blocks)
            .collect();
        let (take_active, focus) = self.focus_before(window, &sources);
        let layout = arrange(&self.classes(&blocks), area);
        let t = self
            .tab_mut(*target)
            .ok_or(SessionError::UnknownTab(*target))?;
        t.layout = layout;
        t.magnified = None;
        t.focused = focus
            .filter(|f| blocks.contains(f))
            .or(t.focused)
            .or_else(|| blocks.first().copied());
        let w = self
            .window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        for tab in rest {
            w.close_tab(*tab)?;
        }
        if take_active {
            w.activate(*target)?;
        }
        let target = *target;
        self.repoint_origins(rest, |_, _| Some(target));
        Ok(Regrouped {
            tabs: vec![target],
            closed: rest.to_vec(),
            docked: Vec::new(),
        })
    }

    /// Detached windows whose origin is one of the removed tabs `closed` get the origin `to(block)`.
    fn repoint_origins(
        &mut self,
        closed: &[TabId],
        to: impl Fn(&Session, BlockId) -> Option<TabId>,
    ) {
        let homes: Vec<(WindowId, Option<TabId>)> = self
            .windows
            .iter()
            .filter(|w| {
                w.detached
                    .and_then(|d| d.origin)
                    .is_some_and(|o| closed.contains(&o))
            })
            .map(|w| {
                let block = w.tabs.iter().flat_map(Tab::blocks).next();
                (w.id, block.and_then(|b| to(self, b)))
            })
            .collect();
        for (w, home) in homes {
            if let Some(d) = self.window_mut(w).and_then(|w| w.detached.as_mut()) {
                d.origin = home;
            }
        }
    }

    /// The block tabs of normal window `window` among `tabs`, in tab order.
    fn block_tabs_of(&self, window: WindowId, tabs: &[TabId]) -> Result<Vec<TabId>, SessionError> {
        let w = self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        if w.is_detached() {
            return Err(SessionError::Detached(window));
        }
        Ok(w.tabs
            .iter()
            .filter(|t| t.holds_blocks() && tabs.contains(&t.id))
            .map(|t| t.id)
            .collect())
    }

    /// Whether the result of an operation on `sources` becomes the active tab (the active tab is
    /// among them, or is no block tab), and the block focused before (in the active tab).
    fn focus_before(&self, window: WindowId, sources: &[TabId]) -> (bool, Option<BlockId>) {
        let active = self.window(window).and_then(|w| w.active());
        match active {
            Some(t) if sources.contains(&t.id) => (true, t.focused),
            Some(t) => (!t.holds_blocks(), None),
            None => (true, None),
        }
    }

    /// The blocks with their class for [`arrange`].
    fn classes(&self, blocks: &[BlockId]) -> Vec<(BlockId, BlockClass)> {
        blocks
            .iter()
            .map(|b| {
                (
                    *b,
                    self.spec(*b).map_or(BlockClass::Large, BlockSpec::class),
                )
            })
            .collect()
    }

    fn regroup(
        &mut self,
        window: WindowId,
        tabs: &[TabId],
        detached: &[Homed],
        local_name: &str,
        area: Size,
    ) -> Result<Regrouped, SessionError> {
        let sources = self.block_tabs_of(window, tabs)?;
        // All blocks in order: each tab's layout, followed by the blocks detached from it; blocks
        // without a home tab here come last.
        let mut order: Vec<BlockId> = Vec::new();
        for t in &sources {
            order.extend(self.tab(*t).map(Tab::blocks).unwrap_or_default());
            order.extend(
                detached
                    .iter()
                    .filter(|(_, o)| *o == Some(*t))
                    .map(|(b, _)| *b),
            );
        }
        order.extend(
            detached
                .iter()
                .filter(|(_, o)| !o.is_some_and(|o| sources.contains(&o)))
                .map(|(b, _)| *b),
        );
        if order.is_empty() {
            return Ok(Regrouped::default());
        }
        let mut docked: Vec<WindowId> = Vec::new();
        for (b, _) in detached {
            if let Some(w) = self.detached_window_of(*b)
                && !docked.contains(&w)
            {
                docked.push(w);
            }
        }

        // Groups: this machine first, then each connection in order of appearance.
        let mut local: Vec<BlockId> = Vec::new();
        let mut remote: Vec<(BlockPlace, Vec<BlockId>)> = Vec::new();
        for b in &order {
            let place = self.spec(*b).map_or(BlockPlace::Local, BlockSpec::place);
            if place == BlockPlace::Local {
                local.push(*b);
            } else if let Some((_, v)) = remote.iter_mut().find(|(p, _)| p.same_as(&place)) {
                v.push(*b);
            } else {
                remote.push((place, vec![*b]));
            }
        }
        let mut groups: Vec<(BlockPlace, String, Vec<BlockId>)> = Vec::new();
        if !local.is_empty() {
            groups.push((BlockPlace::Local, local_name.to_owned(), local));
        }
        groups.extend(remote.into_iter().map(|(p, v)| {
            let name = p.name().unwrap_or_default().to_owned();
            (p, name, v)
        }));

        let (take_active, focus) = self.focus_before(window, &sources);
        let w = self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        let at = sources
            .first()
            .and_then(|t| w.tab_index(*t))
            .unwrap_or(w.tabs.len());

        let mut new_tabs = Vec::new();
        let mut places: Vec<(BlockPlace, TabId)> = Vec::new();
        let mut activate = None;
        for (i, (place, name, blocks)) in groups.into_iter().enumerate() {
            let id = self.alloc_tab_id();
            places.push((place, id));
            let mut tab = Tab::empty(id, name, TabKind::Blocks);
            tab.layout = arrange(&self.classes(&blocks), area);
            tab.focused = match focus.filter(|f| blocks.contains(f)) {
                Some(f) => {
                    activate = Some(id);
                    Some(f)
                }
                None => blocks.first().copied(),
            };
            self.window_mut(window)
                .ok_or(SessionError::UnknownWindow(window))?
                .insert_tab(at + i, tab, false)?;
            new_tabs.push(id);
        }

        // The blocks now sit in the new tabs: remove the tabs and detached windows they came from.
        let w = self
            .window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        for t in &sources {
            w.close_tab(*t)?;
        }
        if take_active && let Some(t) = activate.or_else(|| new_tabs.first().copied()) {
            w.activate(t)?;
        }
        self.windows.retain(|w| !docked.contains(&w.id));
        // Blocks still detached from a removed tab dock into the tab of their connection from now on.
        let first = new_tabs.first().copied();
        let tab_of = |s: &Session, b: BlockId| {
            let place = s.spec(b).map_or(BlockPlace::Local, BlockSpec::place);
            places
                .iter()
                .find(|(p, _)| p.same_as(&place))
                .map(|(_, t)| *t)
                .or(first)
        };
        self.repoint_origins(&sources, tab_of);
        Ok(Regrouped {
            tabs: new_tabs,
            closed: sources,
            docked,
        })
    }
}

#[cfg(test)]
#[path = "regroup_tests.rs"]
mod tests;
