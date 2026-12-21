//! The whole state: windows, their tabs and the block specs, with consistency checks.

use crate::arrange::BlockClass;
use crate::geom::{Rect, Size};
use crate::ids::{BlockId, TabId, WindowId};
use crate::layout::{Direction, DropZone, LayoutError};
use crate::spec::BlockSpec;
use crate::tab::{Tab, TabKind};
use crate::window::{Window, WindowError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

/// Format version written by this crate (`version` field).
pub const SESSION_VERSION: u32 = 1;

fn current_version() -> u32 {
    SESSION_VERSION
}

fn first_id() -> u64 {
    1
}

/// Errors of session operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// No window with this id.
    UnknownWindow(WindowId),
    /// No tab with this id.
    UnknownTab(TabId),
    /// No block with this id.
    UnknownBlock(BlockId),
    /// A layout operation failed.
    Layout(LayoutError),
    /// A window operation failed.
    Window(WindowError),
    /// Not possible in the slim window of a detached block (it holds exactly one block and no
    /// further tabs), or with a block or tab of such a window.
    Detached(WindowId),
    /// Docking needs a detached block.
    NotDetached(BlockId),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownWindow(id) => write!(f, "unknown window {id}"),
            Self::UnknownTab(id) => write!(f, "unknown tab {id}"),
            Self::UnknownBlock(id) => write!(f, "unknown block {id}"),
            Self::Layout(e) => e.fmt(f),
            Self::Window(e) => e.fmt(f),
            Self::Detached(id) => write!(f, "window {id} holds a detached block"),
            Self::NotDetached(id) => write!(f, "block {id} is not detached"),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<LayoutError> for SessionError {
    fn from(e: LayoutError) -> Self {
        Self::Layout(e)
    }
}

impl From<WindowError> for SessionError {
    fn from(e: WindowError) -> Self {
        Self::Window(e)
    }
}

/// Result of [`Session::new_window`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewWindow {
    /// The new window.
    pub window: WindowId,
    /// Its first tab.
    pub tab: TabId,
    /// The block in that tab.
    pub block: BlockId,
}

/// What a close operation removed. The app uses `blocks` to shut down the terminals etc.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Closed {
    /// Blocks that no longer exist (their specs are gone from the session).
    pub blocks: Vec<BlockId>,
    /// Set if a tab was removed ([`Session::close_tab`]). Closing a block never removes its
    /// tab, even when the tab becomes empty.
    pub tab: Option<TabId>,
    /// Set if the window was removed ([`Session::close_window`], or closing its last tab).
    /// The app typically quits when `Session::windows` is empty afterwards.
    pub window: Option<WindowId>,
}

/// An inconsistency found by [`Session::validate`] / fixed by [`Session::repair`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The file was written by a newer version; unknown data may be lost on save. Not repaired.
    NewerVersion(u32),
    /// A block in a layout has no spec; it was removed from the layout.
    BlockWithoutSpec(BlockId),
    /// A spec belongs to no layout; it was dropped.
    SpecWithoutBlock(BlockId),
    /// A block appears more than once (in one or several tabs); extra occurrences removed.
    DuplicateBlock(BlockId),
    /// A tab id appears more than once; the extra ones were removed.
    DuplicateTab(TabId),
    /// A window id appears more than once; the extra ones were removed.
    DuplicateWindow(WindowId),
    /// A window without tabs was removed. (Tabs without blocks are valid and kept.)
    EmptyWindow(WindowId),
    /// `focused` / `magnified` of the tab was invalid and reset.
    BadFocus(TabId),
    /// `active_tab` of the window was invalid and reset.
    BadActiveTab(WindowId),
    /// A split ratio was invalid and reset.
    BadRatio(TabId),
    /// The id counter was not above all used ids and was raised.
    IdCounterTooLow,
    /// A settings tab held blocks; it became a normal block tab (nothing is lost).
    BlocksInSettingsTab(TabId),
    /// A window had a second settings tab; it was removed (settings tabs hold no data).
    DuplicateSettingsTab(TabId),
    /// A detached window did not hold exactly one tab with exactly one block; it became a
    /// normal window (nothing is lost). Detached windows without a block are removed
    /// ([`Problem::EmptyWindow`]).
    BadDetachedWindow(WindowId),
}

/// The complete layout state of the program.
///
/// Every block is in exactly one tab's layout and has exactly one entry in `blocks`.
/// Mutate through the methods; direct field access is for reading (and for tests).
/// [`Session::validate`] checks the invariants, [`Session::repair`] fixes a loaded session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Format version of the stored session ([`SESSION_VERSION`] when written by this crate).
    #[serde(default = "current_version")]
    pub version: u32,
    #[serde(default = "first_id")]
    pub(crate) next_id: u64,
    /// The windows, in the order they were opened.
    #[serde(default)]
    pub windows: Vec<Window>,
    /// What each block is. Serialised as a list of `{id, spec}` so that it works in every
    /// format (TOML has no integer map keys).
    #[serde(default, with = "block_list")]
    pub blocks: BTreeMap<BlockId, BlockSpec>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

mod block_list {
    use super::{BTreeMap, BlockId, BlockSpec};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Entry {
        id: BlockId,
        spec: BlockSpec,
    }

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<BlockId, BlockSpec>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_seq(map.iter().map(|(id, spec)| Entry {
            id: *id,
            spec: spec.clone(),
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<BlockId, BlockSpec>, D::Error> {
        let list = Vec::<Entry>::deserialize(d)?;
        Ok(list.into_iter().map(|e| (e.id, e.spec)).collect())
    }
}

impl Session {
    /// An empty session (no windows).
    pub fn new() -> Self {
        Self {
            version: SESSION_VERSION,
            next_id: 1,
            windows: Vec::new(),
            blocks: BTreeMap::new(),
        }
    }

    fn alloc(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// A fresh block id; ids of blocks, tabs and windows come from one counter and are never reused.
    pub fn alloc_block_id(&mut self) -> BlockId {
        BlockId(self.alloc())
    }

    /// A fresh tab id; see [`Session::alloc_block_id`].
    pub fn alloc_tab_id(&mut self) -> TabId {
        TabId(self.alloc())
    }

    /// A fresh window id; see [`Session::alloc_block_id`].
    pub fn alloc_window_id(&mut self) -> WindowId {
        WindowId(self.alloc())
    }

    // ---- lookup -------------------------------------------------------------------------

    /// The window with this id.
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// The window with this id, for changing.
    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    /// The tab with this id in any window.
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.windows.iter().find_map(|w| w.tab(id))
    }

    /// The tab with this id in any window, for changing.
    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.windows.iter_mut().find_map(|w| w.tab_mut(id))
    }

    /// The window that contains a tab.
    pub fn window_of_tab(&self, id: TabId) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|w| w.tab(id).is_some())
            .map(|w| w.id)
    }

    /// The window and tab that contain a block.
    pub fn locate_block(&self, id: BlockId) -> Option<(WindowId, TabId)> {
        self.windows
            .iter()
            .find_map(|w| w.tabs.iter().find(|t| t.contains(id)).map(|t| (w.id, t.id)))
    }

    /// What the block is; `None` for an unknown id.
    pub fn spec(&self, id: BlockId) -> Option<&BlockSpec> {
        self.blocks.get(&id)
    }

    /// What the block is, for changing; `None` for an unknown id.
    pub fn spec_mut(&mut self, id: BlockId) -> Option<&mut BlockSpec> {
        self.blocks.get_mut(&id)
    }

    /// The detached window holding tab `id`, if it is in one.
    pub(crate) fn detached_window_of_tab(&self, id: TabId) -> Option<WindowId> {
        self.window_of_tab(id)
            .filter(|w| self.window(*w).is_some_and(Window::is_detached))
    }

    /// Fails with [`SessionError::Detached`] if tab `id` is in a detached window.
    pub(crate) fn ensure_not_detached(&self, id: TabId) -> Result<(), SessionError> {
        match self.detached_window_of_tab(id) {
            Some(w) => Err(SessionError::Detached(w)),
            None => Ok(()),
        }
    }

    /// Removes the detached window holding `tab` if the tab has no block any more (its block
    /// was moved or closed). Returns the removed window.
    pub(crate) fn drop_if_emptied(&mut self, tab: TabId) -> Option<WindowId> {
        let w = self.detached_window_of_tab(tab)?;
        if !self.tab(tab).is_some_and(Tab::is_empty) {
            return None;
        }
        self.windows.retain(|x| x.id != w);
        Some(w)
    }

    pub(crate) fn tab_of_block_mut(&mut self, id: BlockId) -> Result<&mut Tab, SessionError> {
        let (_, tab) = self
            .locate_block(id)
            .ok_or(SessionError::UnknownBlock(id))?;
        self.tab_mut(tab).ok_or(SessionError::UnknownTab(tab))
    }

    // ---- creating -----------------------------------------------------------------------

    /// Creates a window with one tab holding one block.
    pub fn new_window(&mut self, tab_name: Option<&str>, spec: BlockSpec) -> NewWindow {
        let window = self.alloc_window_id();
        let tab = self.alloc_tab_id();
        let block = self.alloc_block_id();
        let name = tab_name.map_or_else(|| "Tab 1".to_string(), str::to_string);
        let mut w = Window::new(window);
        w.tabs.push(Tab::new(tab, name, block));
        w.active_tab = Some(tab);
        self.windows.push(w);
        self.blocks.insert(block, spec);
        NewWindow { window, tab, block }
    }

    /// Creates a window with one empty tab (no block): where the program starts without a
    /// saved session and what a new window shows. `tab_name = None` gives "Tab 1".
    pub fn new_empty_window(&mut self, tab_name: Option<&str>) -> (WindowId, TabId) {
        let window = self.alloc_window_id();
        let tab = self.alloc_tab_id();
        let name = tab_name.map_or_else(|| "Tab 1".to_string(), str::to_string);
        let mut w = Window::new(window);
        w.tabs.push(Tab::empty(tab, name, TabKind::Blocks));
        w.active_tab = Some(tab);
        self.windows.push(w);
        (window, tab)
    }

    /// Adds a tab with one block to a window. `name = None` gives "Tab N".
    pub fn add_tab(
        &mut self,
        window: WindowId,
        name: Option<&str>,
        spec: BlockSpec,
        activate: bool,
    ) -> Result<(TabId, BlockId), SessionError> {
        let w = self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        if w.is_detached() {
            return Err(SessionError::Detached(window));
        }
        let count = w.tabs.len();
        let tab = self.alloc_tab_id();
        let block = self.alloc_block_id();
        let name = name.map_or_else(|| format!("Tab {}", count + 1), str::to_string);
        let w = self
            .window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        w.add_tab(Tab::new(tab, name, block), activate)?;
        self.blocks.insert(block, spec);
        Ok((tab, block))
    }

    /// Adds a tab without any block to a window. `name = None` gives "Tab N".
    pub fn add_empty_tab(
        &mut self,
        window: WindowId,
        name: Option<&str>,
        activate: bool,
    ) -> Result<TabId, SessionError> {
        let w = self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        if w.is_detached() {
            return Err(SessionError::Detached(window));
        }
        let count = w.tabs.len();
        let tab = self.alloc_tab_id();
        let name = name.map_or_else(|| format!("Tab {}", count + 1), str::to_string);
        self.window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?
            .add_tab(Tab::empty(tab, name, TabKind::Blocks), activate)?;
        Ok(tab)
    }

    /// Activates the settings tab of `window`, creating it (named `name`, at the end) if the
    /// window has none. Returns the tab and whether it was created.
    pub fn open_settings_tab(
        &mut self,
        window: WindowId,
        name: &str,
    ) -> Result<(TabId, bool), SessionError> {
        let w = self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        if w.is_detached() {
            return Err(SessionError::Detached(window));
        }
        if let Some(tab) = w.settings_tab() {
            self.window_mut(window)
                .ok_or(SessionError::UnknownWindow(window))?
                .activate(tab)?;
            return Ok((tab, false));
        }
        let tab = self.alloc_tab_id();
        self.window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?
            .add_tab(Tab::empty(tab, name, TabKind::Settings), true)?;
        Ok((tab, true))
    }

    /// Splits `target`: the new block (with `spec`) goes on the `direction` side and is focused.
    pub fn split_block(
        &mut self,
        target: BlockId,
        direction: Direction,
        spec: BlockSpec,
    ) -> Result<BlockId, SessionError> {
        let (_, tab) = self
            .locate_block(target)
            .ok_or(SessionError::UnknownBlock(target))?;
        self.ensure_not_detached(tab)?;
        let new = self.alloc_block_id();
        self.tab_of_block_mut(target)?
            .split_block(target, direction, new)?;
        self.blocks.insert(new, spec);
        Ok(new)
    }

    /// Adds a block to a tab without a given position (see `Layout::insert_balanced`).
    pub fn add_block_balanced(
        &mut self,
        tab: TabId,
        spec: BlockSpec,
        area: Rect,
        gap: f32,
    ) -> Result<BlockId, SessionError> {
        self.ensure_not_detached(tab)?;
        let new = self.alloc_block_id();
        self.tab_mut(tab)
            .ok_or(SessionError::UnknownTab(tab))?
            .add_block_balanced(new, area, gap)?;
        self.blocks.insert(new, spec);
        Ok(new)
    }

    // ---- closing ------------------------------------------------------------------------

    /// Closes a block. The tab stays, even when this was its last block (an empty tab is
    /// valid); tabs and windows are only removed by [`Session::close_tab`] /
    /// [`Session::close_window`]. Exception: closing a detached block removes its window.
    pub fn close_block(&mut self, id: BlockId) -> Result<Closed, SessionError> {
        let (_, tab) = self
            .locate_block(id)
            .ok_or(SessionError::UnknownBlock(id))?;
        self.tab_of_block_mut(id)?.close_block(id)?;
        self.blocks.remove(&id);
        let window = self.drop_if_emptied(tab);
        Ok(Closed {
            blocks: vec![id],
            tab: window.map(|_| tab),
            window,
        })
    }

    /// Closes a tab with all its blocks. Closing the last tab of a window closes the window.
    pub fn close_tab(&mut self, tab: TabId) -> Result<Closed, SessionError> {
        let window = self
            .window_of_tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?;
        let blocks = self.tab(tab).map(Tab::blocks).unwrap_or_default();
        for b in &blocks {
            self.blocks.remove(b);
        }
        let mut closed = Closed {
            blocks,
            ..Closed::default()
        };
        self.remove_tab_and_maybe_window(window, tab, &mut closed)?;
        Ok(closed)
    }

    /// Closes a window with all its tabs and blocks.
    pub fn close_window(&mut self, window: WindowId) -> Result<Closed, SessionError> {
        let index = self
            .windows
            .iter()
            .position(|w| w.id == window)
            .ok_or(SessionError::UnknownWindow(window))?;
        let w = self.windows.remove(index);
        let mut closed = Closed {
            window: Some(window),
            ..Closed::default()
        };
        for t in &w.tabs {
            for b in t.blocks() {
                self.blocks.remove(&b);
                closed.blocks.push(b);
            }
        }
        Ok(closed)
    }

    fn remove_tab_and_maybe_window(
        &mut self,
        window: WindowId,
        tab: TabId,
        closed: &mut Closed,
    ) -> Result<(), SessionError> {
        let w = self
            .window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        w.close_tab(tab)?;
        closed.tab = Some(tab);
        if w.tabs.is_empty() {
            self.windows.retain(|w| w.id != window);
            closed.window = Some(window);
        }
        Ok(())
    }

    // ---- moving -------------------------------------------------------------------------

    /// Drag & drop of `id` onto `target` (see `Layout::move_block`): edge zones put `id` next
    /// to `target`, `Center` swaps both. Works within a tab and across tabs and windows; then
    /// the moved block is focused in the target tab, which becomes the active tab of its
    /// window. A source tab that loses its last block stays (empty); a detached window that
    /// loses its block is removed. A block in a detached window is no target.
    pub fn move_block(
        &mut self,
        id: BlockId,
        target: BlockId,
        zone: DropZone,
    ) -> Result<(), SessionError> {
        let (_, a) = self
            .locate_block(id)
            .ok_or(SessionError::UnknownBlock(id))?;
        let (wb, b) = self
            .locate_block(target)
            .ok_or(SessionError::UnknownBlock(target))?;
        self.ensure_not_detached(b)?;
        if a == b {
            self.tab_mut(a)
                .ok_or(SessionError::UnknownTab(a))?
                .move_block(id, target, zone)?;
            return Ok(());
        }
        match zone.direction() {
            None => {
                // Swap across tabs: each block takes the other's place.
                self.tab_mut(a)
                    .ok_or(SessionError::UnknownTab(a))?
                    .replace_block(id, target, false)?;
                self.tab_mut(b)
                    .ok_or(SessionError::UnknownTab(b))?
                    .replace_block(target, id, true)?;
            }
            Some(dir) => {
                self.tab_mut(a)
                    .ok_or(SessionError::UnknownTab(a))?
                    .close_block(id)?;
                self.tab_mut(b)
                    .ok_or(SessionError::UnknownTab(b))?
                    .split_block(target, dir, id)?;
            }
        }
        self.window_mut(wb)
            .ok_or(SessionError::UnknownWindow(wb))?
            .activate(b)?;
        self.drop_if_emptied(a);
        Ok(())
    }

    /// Drag & drop of `id` onto an edge of the whole tab `tab` (see `Layout::move_block_to_edge`):
    /// the block gets the full height/width of that side. Works within a tab and across tabs
    /// and windows; then the moved block is focused and `tab` becomes the active tab of its
    /// window. The tab of a detached window and one that holds no blocks are no targets.
    pub fn move_block_to_tab_edge(
        &mut self,
        id: BlockId,
        tab: TabId,
        dir: Direction,
    ) -> Result<(), SessionError> {
        let (_, a) = self
            .locate_block(id)
            .ok_or(SessionError::UnknownBlock(id))?;
        let wb = self
            .window_of_tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?;
        self.ensure_not_detached(tab)?;
        if !self
            .tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?
            .holds_blocks()
        {
            return Err(LayoutError::NoBlocksHere.into());
        }
        if a == tab {
            self.tab_mut(a)
                .ok_or(SessionError::UnknownTab(a))?
                .move_block_to_edge(id, dir)?;
            return Ok(());
        }
        self.tab_mut(a)
            .ok_or(SessionError::UnknownTab(a))?
            .close_block(id)?;
        self.tab_mut(tab)
            .ok_or(SessionError::UnknownTab(tab))?
            .dock_block_at_edge(id, dir)?;
        self.window_mut(wb)
            .ok_or(SessionError::UnknownWindow(wb))?
            .activate(tab)?;
        self.drop_if_emptied(a);
        Ok(())
    }

    /// "Arrange blocks automatically" for tab `tab` (any window, also a detached one): see
    /// [`Tab::auto_arrange`]. Blocks of the kinds system, directory and processes count as small.
    pub fn auto_arrange_tab(&mut self, tab: TabId, area: Size) -> Result<(), SessionError> {
        let classes: BTreeMap<BlockId, BlockClass> = self
            .tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?
            .blocks()
            .into_iter()
            .map(|id| {
                (
                    id,
                    self.spec(id).map_or(BlockClass::Large, BlockSpec::class),
                )
            })
            .collect();
        self.tab_mut(tab)
            .ok_or(SessionError::UnknownTab(tab))?
            .auto_arrange(area, |id| {
                classes.get(&id).copied().unwrap_or(BlockClass::Large)
            })?;
        Ok(())
    }

    /// Moves `id` into another tab where it fits best (see `Layout::insert_balanced`; an empty
    /// tab gets it as its only block). The block is focused there and the tab becomes the
    /// active tab of its window. Moving into the block's own tab changes nothing. A detached
    /// window that loses its block is removed; the tab of a detached window is no target.
    pub fn move_block_to_tab(
        &mut self,
        id: BlockId,
        tab: TabId,
        area: Rect,
        gap: f32,
    ) -> Result<(), SessionError> {
        let (_, a) = self
            .locate_block(id)
            .ok_or(SessionError::UnknownBlock(id))?;
        let wb = self
            .window_of_tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?;
        if a == tab {
            return Ok(());
        }
        self.ensure_not_detached(tab)?;
        if !self
            .tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?
            .holds_blocks()
        {
            return Err(LayoutError::NoBlocksHere.into());
        }
        self.tab_mut(a)
            .ok_or(SessionError::UnknownTab(a))?
            .close_block(id)?;
        self.tab_mut(tab)
            .ok_or(SessionError::UnknownTab(tab))?
            .add_block_balanced(id, area, gap)?;
        self.window_mut(wb)
            .ok_or(SessionError::UnknownWindow(wb))?
            .activate(tab)?;
        self.drop_if_emptied(a);
        Ok(())
    }

    /// Whether [`Session::move_block_to_new_tab`] would change anything: `window` is a normal
    /// window, and the block is not already alone in a tab of that window.
    pub fn can_move_block_to_new_tab(&self, id: BlockId, window: WindowId) -> bool {
        let Some((wa, a)) = self.locate_block(id) else {
            return false;
        };
        if self.window(window).is_none_or(Window::is_detached) {
            return false;
        }
        !(wa == window && self.tab(a).is_some_and(|t| t.blocks() == [id]))
    }

    /// Moves `id` into a new tab at the end of `window` and activates it; the block keeps its
    /// identity, so whatever runs in it goes on. A block that is alone in a tab of another normal
    /// window moves with that tab (no empty tab stays behind; its window goes if that was its
    /// last tab). Alone in a tab of `window` itself, nothing changes. Otherwise the source tab
    /// keeps its other blocks; a detached window that loses its block is removed.
    /// Returns the tab now holding the block and the source window that went away, if any.
    pub fn move_block_to_new_tab(
        &mut self,
        id: BlockId,
        window: WindowId,
        name: Option<&str>,
    ) -> Result<(TabId, Option<WindowId>), SessionError> {
        let (wa, a) = self
            .locate_block(id)
            .ok_or(SessionError::UnknownBlock(id))?;
        let count = {
            let w = self
                .window(window)
                .ok_or(SessionError::UnknownWindow(window))?;
            if w.is_detached() {
                return Err(SessionError::Detached(window));
            }
            w.tabs.len()
        };
        let alone = self.tab(a).is_some_and(|t| t.blocks() == [id]);
        let source_detached = self.window(wa).is_some_and(Window::is_detached);
        if alone && !source_detached {
            if wa == window {
                return Ok((a, None));
            }
            // The tab itself moves: its name, colour and layout stay.
            let end = self.window(window).map_or(0, |w| w.tabs.len());
            let emptied = self.move_tab_to_window(a, window, end)?;
            return Ok((a, emptied));
        }
        let tab = self.alloc_tab_id();
        let name = name.map_or_else(|| format!("Tab {}", count + 1), str::to_string);
        self.tab_mut(a)
            .ok_or(SessionError::UnknownTab(a))?
            .close_block(id)?;
        self.window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?
            .add_tab(Tab::new(tab, name, id), true)?;
        Ok((tab, self.drop_if_emptied(a)))
    }

    /// Moves a tab into another window at `index` (clamped) and activates it there. Within the
    /// same window this reorders. If the source window ends up without tabs it is removed and
    /// its id returned. A settings tab moved into a window that already has one is dropped and
    /// the existing one activated instead (one settings tab per window). Detached windows
    /// neither give nor take tabs.
    pub fn move_tab_to_window(
        &mut self,
        tab: TabId,
        window: WindowId,
        index: usize,
    ) -> Result<Option<WindowId>, SessionError> {
        let src = self
            .window_of_tab(tab)
            .ok_or(SessionError::UnknownTab(tab))?;
        if self
            .window(window)
            .ok_or(SessionError::UnknownWindow(window))?
            .is_detached()
        {
            return Err(SessionError::Detached(window));
        }
        self.ensure_not_detached(tab)?;
        if src == window {
            let w = self
                .window_mut(window)
                .ok_or(SessionError::UnknownWindow(window))?;
            let from = w.tab_index(tab).ok_or(SessionError::UnknownTab(tab))?;
            let to = index.min(w.tabs.len().saturating_sub(1));
            w.move_tab(from, to)?;
            return Ok(None);
        }
        let moved = self
            .window_mut(src)
            .ok_or(SessionError::UnknownWindow(src))?
            .close_tab(tab)?;
        let target = self
            .window_mut(window)
            .ok_or(SessionError::UnknownWindow(window))?;
        match target.settings_tab() {
            Some(existing) if moved.kind == TabKind::Settings => target.activate(existing)?,
            _ => target.insert_tab(index, moved, true)?,
        }
        let src_empty = self.window(src).is_some_and(|w| w.tabs.is_empty());
        if src_empty {
            self.windows.retain(|w| w.id != src);
            return Ok(Some(src));
        }
        Ok(None)
    }

    // ---- consistency --------------------------------------------------------------------

    /// Lists the inconsistencies of this session without changing it.
    pub fn validate(&self) -> Vec<Problem> {
        self.clone().repair()
    }

    /// Whether [`Session::validate`] finds nothing to repair.
    pub fn is_valid(&self) -> bool {
        self.validate().is_empty()
    }

    /// Repairs a (loaded) session as far as possible instead of failing, and returns what was
    /// fixed. Blocks without spec are dropped from their layout, specs without block are
    /// dropped, duplicates are removed, windows without tabs are removed (empty tabs stay),
    /// focus/active state and the id counter are repaired. A newer `version` is only reported.
    pub fn repair(&mut self) -> Vec<Problem> {
        let mut problems = Vec::new();
        if self.version > SESSION_VERSION {
            problems.push(Problem::NewerVersion(self.version));
        }

        let mut seen_windows = HashSet::new();
        self.windows.retain(|w| {
            let fresh = seen_windows.insert(w.id);
            if !fresh {
                problems.push(Problem::DuplicateWindow(w.id));
            }
            fresh
        });

        let mut seen_tabs = HashSet::new();
        let mut seen_blocks = HashSet::new();
        let blocks = &self.blocks;
        for w in &mut self.windows {
            if w.is_detached() && w.tabs.iter().any(|t| t.kind != TabKind::Blocks) {
                // A detached window never holds a settings tab.
                w.tabs.retain(|t| t.kind == TabKind::Blocks);
                problems.push(Problem::BadDetachedWindow(w.id));
            }
            let active_before = w.active_tab;
            for id in w.sanitize() {
                problems.push(Problem::DuplicateTab(id));
            }
            let mut kept = Vec::new();
            let mut settings_seen = false;
            for mut tab in std::mem::take(&mut w.tabs) {
                if !seen_tabs.insert(tab.id) {
                    problems.push(Problem::DuplicateTab(tab.id));
                    continue;
                }
                if tab.kind == TabKind::Settings {
                    if !tab.layout.is_empty() {
                        tab.kind = TabKind::Blocks;
                        problems.push(Problem::BlocksInSettingsTab(tab.id));
                    } else if settings_seen {
                        problems.push(Problem::DuplicateSettingsTab(tab.id));
                        continue;
                    } else {
                        settings_seen = true;
                    }
                }
                repair_tab(&mut tab, blocks, &mut seen_blocks, &mut problems);
                // A tab that is (or became) empty is kept: empty tabs are valid.
                kept.push(tab);
            }
            w.tabs = kept;
            w.sanitize();
            if w.is_detached() {
                let blocks: usize = w.tabs.iter().map(|t| t.blocks().len()).sum();
                if blocks == 0 {
                    w.tabs.clear(); // removed below as an empty window
                } else if w.tabs.len() != 1 || blocks != 1 {
                    w.detached = None;
                    problems.push(Problem::BadDetachedWindow(w.id));
                }
            }
            if w.active_tab != active_before && !w.tabs.is_empty() {
                problems.push(Problem::BadActiveTab(w.id));
            }
        }
        self.windows.retain(|w| {
            if w.tabs.is_empty() {
                problems.push(Problem::EmptyWindow(w.id));
                false
            } else {
                true
            }
        });

        let orphans: Vec<BlockId> = self
            .blocks
            .keys()
            .filter(|b| !seen_blocks.contains(b))
            .copied()
            .collect();
        for b in orphans {
            self.blocks.remove(&b);
            problems.push(Problem::SpecWithoutBlock(b));
        }

        let max_used = self
            .windows
            .iter()
            .flat_map(|w| std::iter::once(w.id.0).chain(w.tabs.iter().map(|t| t.id.0)))
            .chain(seen_blocks.iter().map(|b| b.0))
            .chain(self.blocks.keys().map(|b| b.0))
            .max()
            .unwrap_or(0);
        if self.next_id <= max_used {
            self.next_id = max_used + 1;
            problems.push(Problem::IdCounterTooLow);
        }
        if self.next_id == 0 {
            self.next_id = 1;
        }
        problems
    }
}

fn repair_tab(
    tab: &mut Tab,
    specs: &BTreeMap<BlockId, BlockSpec>,
    seen_blocks: &mut HashSet<BlockId>,
    problems: &mut Vec<Problem>,
) {
    let repairs = tab.layout.sanitize();
    for b in repairs.removed_duplicates {
        problems.push(Problem::DuplicateBlock(b));
    }
    if repairs.fixed_ratios > 0 {
        problems.push(Problem::BadRatio(tab.id));
    }
    for b in tab.layout.leaves() {
        if !seen_blocks.insert(b) {
            // Already used by an earlier tab.
            let _ = tab.layout.remove(b);
            problems.push(Problem::DuplicateBlock(b));
        } else if !specs.contains_key(&b) {
            let _ = tab.layout.remove(b);
            seen_blocks.remove(&b);
            problems.push(Problem::BlockWithoutSpec(b));
        }
    }
    if tab.sanitize() && !tab.is_empty() {
        problems.push(Problem::BadFocus(tab.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term() -> BlockSpec {
        BlockSpec::terminal("pwsh")
    }

    fn area() -> Rect {
        Rect::new(0.0, 0.0, 1000.0, 800.0)
    }

    fn setup() -> (Session, NewWindow) {
        let mut s = Session::new();
        let nw = s.new_window(None, term());
        (s, nw)
    }

    #[test]
    fn new_window_is_consistent() {
        let (s, nw) = setup();
        assert!(s.is_valid());
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.tab(nw.tab).map(|t| t.name.as_str()), Some("Tab 1"));
        assert_eq!(s.spec(nw.block), Some(&term()));
        assert_eq!(s.locate_block(nw.block), Some((nw.window, nw.tab)));
        assert_eq!(s.window_of_tab(nw.tab), Some(nw.window));
        assert_eq!(s.locate_block(BlockId(999)), None);
    }

    #[test]
    fn new_empty_window_has_one_empty_tab() {
        let mut s = Session::new();
        let (w, t) = s.new_empty_window(Some("Tab 1"));
        assert!(s.is_valid());
        assert!(s.blocks.is_empty());
        let tab = s.tab(t).unwrap();
        assert!(tab.is_empty() && tab.holds_blocks());
        assert_eq!(s.window(w).unwrap().active_tab, Some(t));
        // A block opened into it fills the empty tab (no extra tab).
        s.add_block_balanced(t, term(), area(), 4.0).unwrap();
        assert_eq!(s.window(w).unwrap().tabs.len(), 1);
        assert!(s.is_valid());
    }

    #[test]
    fn ids_are_unique() {
        let (mut s, nw) = setup();
        let (t2, b2) = s.add_tab(nw.window, Some("x"), term(), false).unwrap();
        let b3 = s.split_block(nw.block, Direction::Right, term()).unwrap();
        let all = [nw.window.0, nw.tab.0, nw.block.0, t2.0, b2.0, b3.0];
        let set: HashSet<_> = all.iter().collect();
        assert_eq!(set.len(), all.len());
    }

    #[test]
    fn add_tab_and_activate() {
        let (mut s, nw) = setup();
        let (t2, _) = s.add_tab(nw.window, None, term(), false).unwrap();
        assert_eq!(s.window(nw.window).and_then(|w| w.active_tab), Some(nw.tab));
        assert_eq!(s.tab(t2).map(|t| t.name.as_str()), Some("Tab 2"));
        let (t3, _) = s.add_tab(nw.window, None, term(), true).unwrap();
        assert_eq!(s.window(nw.window).and_then(|w| w.active_tab), Some(t3));
        assert_eq!(
            s.add_tab(WindowId(99), None, term(), true),
            Err(SessionError::UnknownWindow(WindowId(99)))
        );
        assert!(s.is_valid());
    }

    #[test]
    fn add_empty_tab_has_no_block() {
        let (mut s, nw) = setup();
        let t2 = s.add_empty_tab(nw.window, None, true).unwrap();
        assert_eq!(s.window(nw.window).and_then(|w| w.active_tab), Some(t2));
        assert!(s.tab(t2).is_some_and(|t| t.is_empty() && t.holds_blocks()));
        assert_eq!(s.blocks.len(), 1);
        assert!(s.is_valid());
        let b = s.add_block_balanced(t2, term(), area(), 4.0).unwrap();
        assert_eq!(s.tab(t2).and_then(|t| t.focused), Some(b));
    }

    #[test]
    fn split_registers_spec_and_focus() {
        let (mut s, nw) = setup();
        let b = s
            .split_block(
                nw.block,
                Direction::Down,
                BlockSpec::terminal("cmd").with_cwd(Some("C:\\".into())),
            )
            .unwrap();
        assert_eq!(s.tab(nw.tab).and_then(|t| t.focused), Some(b));
        assert!(matches!(s.spec(b), Some(BlockSpec::Terminal { profile, .. }) if profile == "cmd"));
        assert_eq!(
            s.split_block(BlockId(999), Direction::Left, term()),
            Err(SessionError::UnknownBlock(BlockId(999)))
        );
        assert_eq!(s.blocks.len(), 2);
        assert!(s.is_valid());
    }

    #[test]
    fn balanced_add() {
        let (mut s, nw) = setup();
        let b = s.add_block_balanced(nw.tab, term(), area(), 4.0).unwrap();
        assert_eq!(s.tab(nw.tab).map(Tab::blocks), Some(vec![nw.block, b]));
        assert_eq!(
            s.add_block_balanced(TabId(99), term(), area(), 4.0),
            Err(SessionError::UnknownTab(TabId(99)))
        );
        assert_eq!(s.blocks.len(), 2);
    }

    #[test]
    fn close_block_cascades() {
        let (mut s, nw) = setup();
        let b2 = s.split_block(nw.block, Direction::Right, term()).unwrap();
        let (t2, b3) = s.add_tab(nw.window, None, term(), true).unwrap();

        let c = s.close_block(b2).unwrap();
        assert_eq!(
            c,
            Closed {
                blocks: vec![b2],
                tab: None,
                window: None
            }
        );
        assert!(s.spec(b2).is_none());

        // Closing the only block of a tab keeps the (now empty) tab, and it stays active.
        let c = s.close_block(b3).unwrap();
        assert_eq!((c.tab, c.window), (None, None));
        let t = s.tab(t2).unwrap();
        assert!(t.is_empty());
        assert_eq!((t.focused, t.magnified), (None, None));
        assert_eq!(s.window(nw.window).and_then(|w| w.active_tab), Some(t2));

        // Closing the last block of the window keeps tab and window.
        let c = s.close_block(nw.block).unwrap();
        assert_eq!((c.tab, c.window), (None, None));
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.window(nw.window).map(|w| w.tabs.len()), Some(2));
        assert!(s.blocks.is_empty());
        assert!(s.is_valid(), "{:?}", s.validate());
        assert_eq!(
            s.close_block(nw.block),
            Err(SessionError::UnknownBlock(nw.block))
        );

        // An empty tab takes new blocks again.
        let b4 = s.add_block_balanced(t2, term(), area(), 4.0).unwrap();
        assert_eq!(s.tab(t2).and_then(|t| t.focused), Some(b4));
        assert!(s.is_valid());
    }

    #[test]
    fn empty_tab_survives_serde_and_repair() {
        let (mut s, nw) = setup();
        s.close_block(nw.block).unwrap();
        let json = serde_json::to_string(&s).unwrap();
        let mut back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repair(), vec![]);
        assert!(back.tab(nw.tab).is_some_and(Tab::is_empty));
        assert_eq!(back, s);
    }

    #[test]
    fn close_tab_and_window() {
        let (mut s, nw) = setup();
        let b2 = s.split_block(nw.block, Direction::Right, term()).unwrap();
        let (t2, b3) = s.add_tab(nw.window, None, term(), false).unwrap();
        let c = s.close_tab(nw.tab).unwrap();
        assert_eq!(c.tab, Some(nw.tab));
        assert_eq!(c.window, None);
        let mut closed = c.blocks.clone();
        closed.sort();
        assert_eq!(closed, vec![nw.block, b2]);
        assert_eq!(s.window(nw.window).and_then(|w| w.active_tab), Some(t2));
        assert_eq!(s.blocks.len(), 1);
        let c = s.close_tab(t2).unwrap();
        assert_eq!(c.window, Some(nw.window));
        assert_eq!(c.blocks, vec![b3]);
        assert!(s.windows.is_empty());
        assert_eq!(s.close_tab(t2), Err(SessionError::UnknownTab(t2)));

        let a = s.new_window(None, term());
        let b = s.new_window(None, term());
        let c = s.close_window(a.window).unwrap();
        assert_eq!(c.blocks, vec![a.block]);
        assert_eq!(c.window, Some(a.window));
        assert_eq!(s.windows.len(), 1);
        assert!(s.spec(b.block).is_some());
        assert_eq!(
            s.close_window(a.window),
            Err(SessionError::UnknownWindow(a.window))
        );
        assert!(s.is_valid());
    }

    #[test]
    fn move_block_within_tab() {
        let (mut s, nw) = setup();
        let b2 = s.split_block(nw.block, Direction::Right, term()).unwrap();
        s.move_block(nw.block, b2, DropZone::Center).unwrap();
        assert_eq!(s.tab(nw.tab).map(Tab::blocks), Some(vec![b2, nw.block]));
        assert_eq!(
            s.move_block(BlockId(77), b2, DropZone::Left),
            Err(SessionError::UnknownBlock(BlockId(77)))
        );
        assert_eq!(
            s.move_block(b2, BlockId(77), DropZone::Left),
            Err(SessionError::UnknownBlock(BlockId(77)))
        );
        s.move_block(b2, b2, DropZone::Left).unwrap();
        assert!(s.is_valid());
    }

    #[test]
    fn move_block_to_tab_edge_within_and_across_tabs() {
        let (mut s, nw) = setup();
        let b2 = s.split_block(nw.block, Direction::Right, term()).unwrap();
        let b3 = s.split_block(b2, Direction::Right, term()).unwrap();
        // Within the tab: b3 to the left edge, focused.
        s.move_block_to_tab_edge(b3, nw.tab, Direction::Left)
            .unwrap();
        assert_eq!(s.tab(nw.tab).map(Tab::blocks), Some(vec![b3, nw.block, b2]));
        assert_eq!(s.tab(nw.tab).and_then(|t| t.focused), Some(b3));
        // Across tabs: b2 to the bottom of tab 2, which becomes active.
        let (t2, b4) = s.add_tab(nw.window, None, term(), false).unwrap();
        s.move_block_to_tab_edge(b2, t2, Direction::Down).unwrap();
        assert_eq!(s.tab(t2).map(Tab::blocks), Some(vec![b4, b2]));
        assert_eq!(s.tab(nw.tab).map(Tab::blocks), Some(vec![b3, nw.block]));
        assert_eq!(s.window(nw.window).and_then(|w| w.active_tab), Some(t2));
        assert_eq!(
            s.move_block_to_tab_edge(BlockId(77), t2, Direction::Up),
            Err(SessionError::UnknownBlock(BlockId(77)))
        );
        assert!(s.is_valid());
    }

    #[test]
    fn move_block_across_tabs() {
        let (mut s, nw) = setup();
        let b2 = s.split_block(nw.block, Direction::Right, term()).unwrap();
        let (t2, b3) = s.add_tab(nw.window, None, term(), false).unwrap();

        // Edge zone: b2 goes left of b3 in tab 2, which becomes active.
        s.move_block(b2, b3, DropZone::Left).unwrap();
        assert_eq!(s.tab(nw.tab).map(Tab::blocks), Some(vec![nw.block]));
        assert_eq!(s.tab(nw.tab).and_then(|t| t.focused), Some(nw.block));
        let t = s.tab(t2).unwrap();
        assert_eq!((t.blocks(), t.focused), (vec![b2, b3], Some(b2)));
        assert_eq!(s.window(nw.window).and_then(|w| w.active_tab), Some(t2));
        assert_eq!(s.locate_block(b2), Some((nw.window, t2)));
        assert!(s.is_valid());

        // Centre: swap across tabs, positions are kept.
        s.move_block(nw.block, b3, DropZone::Center).unwrap();
        assert_eq!(s.tab(nw.tab).map(Tab::blocks), Some(vec![b3]));
        assert_eq!(s.tab(nw.tab).and_then(|t| t.focused), Some(b3));
        let t = s.tab(t2).unwrap();
        assert_eq!(
            (t.blocks(), t.focused),
            (vec![b2, nw.block], Some(nw.block))
        );
        assert!(s.is_valid());

        // Moving the last block out leaves an empty tab behind.
        s.move_block(b3, b2, DropZone::Bottom).unwrap();
        assert!(s.tab(nw.tab).is_some_and(Tab::is_empty));
        assert_eq!(s.window(nw.window).map(|w| w.tabs.len()), Some(2));
        assert!(s.is_valid(), "{:?}", s.validate());
    }

    #[test]
    fn move_block_across_windows_and_into_tabs() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let a2 = s.split_block(a.block, Direction::Down, term()).unwrap();
        let b = s.new_window(None, term());
        let (bt2, _) = s.add_tab(b.window, None, term(), false).unwrap();

        s.move_block(a2, b.block, DropZone::Right).unwrap();
        assert_eq!(s.locate_block(a2), Some((b.window, b.tab)));
        assert_eq!(s.window(b.window).and_then(|w| w.active_tab), Some(b.tab));

        // Into another tab (balanced), which becomes active.
        s.move_block_to_tab(a2, bt2, area(), 4.0).unwrap();
        assert_eq!(s.locate_block(a2), Some((b.window, bt2)));
        assert_eq!(s.tab(bt2).and_then(|t| t.focused), Some(a2));
        assert_eq!(s.window(b.window).and_then(|w| w.active_tab), Some(bt2));
        // Same tab: nothing changes.
        s.move_block_to_tab(a2, bt2, area(), 4.0).unwrap();
        assert_eq!(s.tab(bt2).map(Tab::blocks).map(|v| v.len()), Some(2));

        // Into an empty tab: it becomes the only block.
        s.move_block_to_tab(a.block, b.tab, area(), 4.0).unwrap();
        assert!(s.tab(a.tab).is_some_and(Tab::is_empty));
        s.move_block_to_tab(a2, a.tab, area(), 4.0).unwrap();
        let t = s.tab(a.tab).unwrap();
        assert_eq!((t.blocks(), t.focused), (vec![a2], Some(a2)));
        assert_eq!(
            s.move_block_to_tab(a2, TabId(999), area(), 4.0),
            Err(SessionError::UnknownTab(TabId(999)))
        );
        assert!(s.is_valid(), "{:?}", s.validate());
    }

    #[test]
    fn a_block_moves_into_a_new_tab() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let a2 = s.split_block(a.block, Direction::Right, term()).unwrap();
        let b = s.new_window(None, term());

        // One of two blocks: a new tab at the end, active; the block keeps its spec.
        assert!(s.can_move_block_to_new_tab(a2, a.window));
        let (t, gone) = s.move_block_to_new_tab(a2, a.window, None).unwrap();
        assert_eq!(gone, None);
        let w = s.window(a.window).unwrap();
        assert_eq!(w.tabs.iter().map(|x| x.id).collect::<Vec<_>>(), [a.tab, t]);
        assert_eq!(w.active_tab, Some(t));
        assert_eq!(s.tab(t).map(Tab::blocks), Some(vec![a2]));
        assert_eq!(s.tab(t).map(|x| x.name.as_str()), Some("Tab 2"));
        assert_eq!(s.tab(a.tab).map(Tab::blocks), Some(vec![a.block]));
        assert_eq!(s.spec(a2), Some(&term()));

        // Alone in a tab of that window: nothing changes.
        assert!(!s.can_move_block_to_new_tab(a2, a.window));
        let (same, gone) = s.move_block_to_new_tab(a2, a.window, None).unwrap();
        assert_eq!((same, gone), (t, None));
        assert_eq!(s.window(a.window).map(|w| w.tabs.len()), Some(2));

        // Alone in a tab, to another window: the tab moves along, no empty tab stays behind.
        assert!(s.can_move_block_to_new_tab(a2, b.window));
        let (moved, gone) = s.move_block_to_new_tab(a2, b.window, Some("X")).unwrap();
        assert_eq!((moved, gone), (t, None));
        assert_eq!(s.window(a.window).map(|w| w.tabs.len()), Some(1));
        assert_eq!(s.window(b.window).map(|w| w.tabs.len()), Some(2));
        assert_eq!(s.window(b.window).and_then(|w| w.active_tab), Some(t));

        // Its last tab: the source window goes with it.
        let (_, gone) = s.move_block_to_new_tab(a.block, b.window, None).unwrap();
        assert_eq!(gone, Some(a.window));
        assert_eq!(s.windows.len(), 1);
        assert!(s.is_valid(), "{:?}", s.validate());
    }

    #[test]
    fn a_detached_block_moves_into_a_new_tab_and_its_window_goes() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let a2 = s.split_block(a.block, Direction::Right, term()).unwrap();
        let d = s.detach_block(a2).unwrap();
        assert!(s.can_move_block_to_new_tab(a2, a.window));
        // No target in a detached window.
        assert!(!s.can_move_block_to_new_tab(a.block, d.window));
        assert_eq!(
            s.move_block_to_new_tab(a.block, d.window, None),
            Err(SessionError::Detached(d.window))
        );
        let (t, gone) = s.move_block_to_new_tab(a2, a.window, None).unwrap();
        assert_eq!(gone, Some(d.window));
        assert_eq!(s.tab(t).map(Tab::blocks), Some(vec![a2]));
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.window(a.window).map(|w| w.tabs.len()), Some(2));
        assert!(s.is_valid(), "{:?}", s.validate());
    }

    #[test]
    fn move_tab_between_windows() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let (a2, _) = s.add_tab(a.window, None, term(), false).unwrap();
        let b = s.new_window(None, term());
        let emptied = s.move_tab_to_window(a2, b.window, 0).unwrap();
        assert_eq!(emptied, None);
        let wb = s.window(b.window).unwrap();
        assert_eq!(wb.tabs[0].id, a2);
        assert_eq!(wb.active_tab, Some(a2));
        assert_eq!(s.window(a.window).map(|w| w.tabs.len()), Some(1));
        // Moving the last tab of a window removes that window.
        let emptied = s.move_tab_to_window(a.tab, b.window, 99).unwrap();
        assert_eq!(emptied, Some(a.window));
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.window(b.window).map(|w| w.tabs.len()), Some(3));
        assert!(s.is_valid());
        // Same window: reorder.
        s.move_tab_to_window(a.tab, b.window, 0).unwrap();
        assert_eq!(s.window(b.window).map(|w| w.tabs[0].id), Some(a.tab));
        s.move_tab_to_window(a.tab, b.window, 99).unwrap();
        assert_eq!(s.window(b.window).map(|w| w.tabs[2].id), Some(a.tab));
        assert_eq!(
            s.move_tab_to_window(TabId(99), b.window, 0),
            Err(SessionError::UnknownTab(TabId(99)))
        );
        assert_eq!(
            s.move_tab_to_window(a.tab, WindowId(99), 0),
            Err(SessionError::UnknownWindow(WindowId(99)))
        );
        assert!(s.is_valid());
    }

    #[test]
    fn serde_roundtrip_and_format() {
        let (mut s, nw) = setup();
        s.split_block(nw.block, Direction::Right, term()).unwrap();
        s.add_tab(nw.window, Some("logs"), BlockSpec::Unknown, true)
            .unwrap();
        let json = serde_json::to_string_pretty(&s).unwrap();
        assert!(json.contains("\"version\": 1"));
        assert!(json.contains("\"type\": \"terminal\""));
        let back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
        // The id counter survives, so ids are not reused after loading.
        let mut back = back;
        let fresh = back.alloc_block_id();
        assert!(!back.blocks.contains_key(&fresh));
        assert!(back.is_valid());
    }

    #[test]
    fn loads_minimal_and_future_documents() {
        let s: Session = serde_json::from_str("{}").unwrap();
        assert_eq!(s, Session::new());
        let doc = r#"{
            "version": 7, "future_field": true,
            "windows": [{"id": 1, "tabs": [{"id": 2, "name": "t",
                "layout": {"root": {"leaf": 3}}, "focused": 3}], "active_tab": 2}],
            "blocks": [{"id": 3, "spec": {"type": "hologram", "x": 1}}]
        }"#;
        let mut s: Session = serde_json::from_str(doc).unwrap();
        assert_eq!(s.spec(BlockId(3)), Some(&BlockSpec::Unknown));
        assert_eq!(
            s.repair(),
            vec![Problem::NewerVersion(7), Problem::IdCounterTooLow]
        );
    }

    fn broken() -> Session {
        // Window 1: tab 2 {3 | 4(no spec) | 3(dup)}, tab 2 duplicate, empty tab 5.
        // Window 1 duplicate. Window 9 without tabs. Orphan spec 8.
        let doc = r#"{
            "next_id": 2,
            "windows": [
              {"id": 1, "active_tab": 99, "tabs": [
                {"id": 2, "name": "a", "focused": 77, "magnified": 3,
                 "layout": {"root": {"split": {"axis": "horizontal", "ratio": 4.0,
                    "first": {"leaf": 3},
                    "second": {"split": {"axis": "vertical", "ratio": 0.5,
                       "first": {"leaf": 4}, "second": {"leaf": 3}}}}}}},
                {"id": 2, "name": "dup", "layout": {"root": {"leaf": 6}}},
                {"id": 5, "name": "empty", "layout": {"root": null}},
                {"id": 10, "name": "stolen", "layout": {"root": {"leaf": 3}}}
              ]},
              {"id": 1, "tabs": []},
              {"id": 9, "tabs": []}
            ],
            "blocks": [
              {"id": 3, "spec": {"type": "terminal"}},
              {"id": 6, "spec": {"type": "terminal"}},
              {"id": 8, "spec": {"type": "terminal"}}
            ]
        }"#;
        serde_json::from_str(doc).unwrap()
    }

    #[test]
    fn repair_fixes_everything() {
        let mut s = broken();
        let before = s.clone();
        let validated = s.validate();
        assert_eq!(s, before, "validate must not mutate");
        let problems = s.repair();
        assert_eq!(problems.len(), validated.len());
        for p in [
            Problem::DuplicateWindow(WindowId(1)),
            Problem::DuplicateTab(TabId(2)),
            Problem::DuplicateBlock(BlockId(3)),
            Problem::BlockWithoutSpec(BlockId(4)),
            Problem::BadRatio(TabId(2)),
            Problem::BadFocus(TabId(2)),
            Problem::EmptyWindow(WindowId(9)),
            Problem::SpecWithoutBlock(BlockId(8)),
            Problem::BadActiveTab(WindowId(1)),
            Problem::IdCounterTooLow,
        ] {
            assert!(problems.contains(&p), "missing {p:?} in {problems:?}");
        }
        assert!(s.is_valid(), "{:?}", s.validate());
        assert_eq!(s.windows.len(), 1);
        let w = &s.windows[0];
        // Empty tab 5 and tab 10 (its only block belonged to tab 2) are kept, empty.
        let ids: Vec<TabId> = w.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![TabId(2), TabId(5), TabId(10)]);
        assert!(w.tabs[1].is_empty() && w.tabs[2].is_empty());
        assert_eq!(w.tabs[2].focused, None);
        assert_eq!(w.active_tab, Some(TabId(2)));
        let t = &w.tabs[0];
        assert_eq!(t.blocks(), vec![BlockId(3)]);
        assert_eq!(t.focused, Some(BlockId(3)));
        assert!(s.blocks.keys().copied().eq([BlockId(3)]));
        // The counter is above every id that is still in use.
        assert!(s.alloc_block_id().0 > 3);
        // Repairing twice changes nothing.
        assert!(s.repair().is_empty());
    }

    #[test]
    fn tab_in_two_windows_is_deduplicated() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let mut w2 = Window::new(WindowId(500));
        w2.tabs.push(s.tab(a.tab).cloned().unwrap());
        w2.active_tab = Some(a.tab);
        s.windows.push(w2);
        let problems = s.repair();
        assert!(problems.contains(&Problem::DuplicateTab(a.tab)));
        assert!(problems.contains(&Problem::EmptyWindow(WindowId(500))));
        assert!(s.is_valid());
        assert_eq!(s.windows.len(), 1);
    }

    #[test]
    fn focus_survives_closing_in_session() {
        let (mut s, nw) = setup();
        let b2 = s.split_block(nw.block, Direction::Right, term()).unwrap();
        let b3 = s.split_block(b2, Direction::Down, term()).unwrap();
        s.close_block(b3).unwrap();
        assert_eq!(s.tab(nw.tab).and_then(|t| t.focused), Some(b2));
        s.tab_mut(nw.tab).unwrap().toggle_magnify();
        s.close_block(b2).unwrap();
        let t = s.tab(nw.tab).unwrap();
        assert_eq!((t.focused, t.magnified), (Some(nw.block), None));
        assert!(s.is_valid());
    }

    #[test]
    fn settings_tab_is_opened_once_per_window() {
        let (mut s, nw) = setup();
        let (tab, created) = s.open_settings_tab(nw.window, "Einstellungen").unwrap();
        assert!(created);
        let w = s.window(nw.window).unwrap();
        assert_eq!((w.tabs.len(), w.active_tab), (2, Some(tab)));
        assert_eq!(w.settings_tab(), Some(tab));
        let t = s.tab(tab).unwrap();
        assert_eq!(
            (t.kind, t.is_empty(), t.focused),
            (TabKind::Settings, true, None)
        );
        assert!(s.is_valid());
        // a second open activates the existing tab
        s.window_mut(nw.window).unwrap().activate(nw.tab).unwrap();
        assert_eq!(s.open_settings_tab(nw.window, "x").unwrap(), (tab, false));
        let w = s.window(nw.window).unwrap();
        assert_eq!((w.tabs.len(), w.active_tab), (2, Some(tab)));
    }

    #[test]
    fn auto_arrange_sorts_small_blocks_aside_and_keeps_focus() {
        let (mut s, nw) = setup();
        let sys = s
            .add_block_balanced(nw.tab, BlockSpec::system(), area(), 4.0)
            .unwrap();
        let t2 = s.add_block_balanced(nw.tab, term(), area(), 4.0).unwrap();
        s.tab_mut(nw.tab).unwrap().set_magnified(Some(t2)).unwrap();
        s.tab_mut(nw.tab).unwrap().focus(nw.block).unwrap();
        s.auto_arrange_tab(nw.tab, Size::new(1600.0, 900.0))
            .unwrap();
        let tab = s.tab(nw.tab).unwrap();
        assert_eq!(tab.magnified, None);
        assert_eq!(tab.focused, Some(nw.block));
        let (r, _) = tab.compute(Rect::new(0.0, 0.0, 1600.0, 900.0), 0.0);
        let rect = |id| r.iter().find(|(b, _)| *b == id).unwrap().1;
        assert_eq!(rect(sys).x, 1200.0);
        assert!(rect(nw.block).right() <= 1200.0 && rect(t2).right() <= 1200.0);
        assert!(s.is_valid());
    }

    #[test]
    fn auto_arrange_refuses_the_settings_tab() {
        let (mut s, nw) = setup();
        let (tab, _) = s.open_settings_tab(nw.window, "E").unwrap();
        assert_eq!(
            s.auto_arrange_tab(tab, Size::new(100.0, 100.0)),
            Err(SessionError::Layout(LayoutError::NoBlocksHere))
        );
    }

    #[test]
    fn settings_tab_takes_no_blocks() {
        let (mut s, nw) = setup();
        let (tab, _) = s.open_settings_tab(nw.window, "E").unwrap();
        assert_eq!(
            s.add_block_balanced(tab, term(), area(), 4.0),
            Err(SessionError::Layout(LayoutError::NoBlocksHere))
        );
        assert_eq!(
            s.move_block_to_tab(nw.block, tab, area(), 4.0),
            Err(SessionError::Layout(LayoutError::NoBlocksHere))
        );
        // the block stays where it was
        assert_eq!(s.locate_block(nw.block), Some((nw.window, nw.tab)));
        assert!(s.tab(tab).unwrap().is_empty());
        assert!(s.is_valid());
    }

    #[test]
    fn moving_a_settings_tab_keeps_one_per_window() {
        let (mut s, a) = setup();
        let b = s.new_window(None, term());
        let (sa, _) = s.open_settings_tab(a.window, "E").unwrap();
        // into a window without one: moves normally
        s.move_tab_to_window(sa, b.window, 0).unwrap();
        assert_eq!(s.window(b.window).unwrap().settings_tab(), Some(sa));
        assert_eq!(s.window(a.window).unwrap().settings_tab(), None);
        // into a window that has one: the moved one is dropped, the existing one activated
        let (sa2, _) = s.open_settings_tab(a.window, "E").unwrap();
        s.window_mut(b.window).unwrap().activate(b.tab).unwrap();
        s.move_tab_to_window(sa2, b.window, 0).unwrap();
        let wb = s.window(b.window).unwrap();
        assert_eq!((wb.tabs.len(), wb.active_tab), (2, Some(sa)));
        assert!(s.tab(sa2).is_none());
        assert!(s.is_valid());
    }

    #[test]
    fn settings_tab_round_trip_and_old_files() {
        let (mut s, nw) = setup();
        let (tab, _) = s.open_settings_tab(nw.window, "E").unwrap();
        let json = serde_json::to_string(&s).unwrap();
        let back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tab(tab).map(|t| t.kind), Some(TabKind::Settings));
        // block tabs leave the field out, so files of older versions look the same
        assert_eq!(json.matches("\"kind\"").count(), 1);
        let old = json.replace(",\"kind\":\"settings\"", "");
        let back: Session = serde_json::from_str(&old).unwrap();
        assert_eq!(back.tab(tab).map(|t| t.kind), Some(TabKind::Blocks));
    }

    #[test]
    fn repair_fixes_settings_tabs() {
        let (mut s, nw) = setup();
        let (tab, _) = s.open_settings_tab(nw.window, "E").unwrap();
        // a second settings tab (hand-edited file) is dropped
        let dup = s.alloc_tab_id();
        s.window_mut(nw.window)
            .unwrap()
            .add_tab(Tab::empty(dup, "E2", TabKind::Settings), false)
            .unwrap();
        // a settings tab with blocks becomes a block tab
        s.tab_mut(nw.tab).unwrap().kind = TabKind::Settings;
        s.window_mut(nw.window).unwrap().tabs.swap(0, 1);
        let problems = s.repair();
        assert!(problems.contains(&Problem::BlocksInSettingsTab(nw.tab)));
        assert!(problems.contains(&Problem::DuplicateSettingsTab(dup)));
        assert_eq!(s.tab(nw.tab).map(|t| t.kind), Some(TabKind::Blocks));
        assert_eq!(s.window(nw.window).unwrap().settings_tab(), Some(tab));
        assert!(s.tab(dup).is_none());
        assert!(s.is_valid());
    }
}
