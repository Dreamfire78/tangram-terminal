//! A tab: a tiling layout plus focus and magnify state.

use crate::arrange::{BlockClass, arrange};
use crate::geom::{Rect, Size};
use crate::ids::{BlockId, TabId};
use crate::layout::{Direction, Divider, DropZone, Layout, LayoutError};
use serde::{Deserialize, Serialize};

/// A tab.
///
/// Invariants (kept by the methods, checked by [`Tab::sanitize`]):
/// - `focused` is `None` only while the layout is empty, otherwise a block of the layout;
/// - `magnified`, if set, is a block of the layout and equals `focused`.
///
/// `layout` is public for read access and for geometry operations such as
/// [`Layout::set_ratio`]; use the `Tab` methods for everything that adds, removes or moves
/// blocks, so focus and magnify stay valid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    /// Identifier, unique in the whole session.
    pub id: TabId,
    /// Name shown on the tab.
    pub name: String,
    /// Accent colour chosen by the user (`[r, g, b]`); older files have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    /// Font Awesome symbol name chosen by the user; older files have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// What the tab shows; older files without the field hold block tabs.
    #[serde(default, skip_serializing_if = "TabKind::is_blocks")]
    pub kind: TabKind,
    /// Split tree of the blocks.
    pub layout: Layout,
    /// The block that has keyboard focus; `None` for none.
    #[serde(default)]
    pub focused: Option<BlockId>,
    /// The block shown full size over the others; `None` for none.
    #[serde(default)]
    pub magnified: Option<BlockId>,
}

/// What a tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabKind {
    /// Tiled blocks (terminals, connections, ...).
    #[default]
    Blocks,
    /// The settings page of the app. Holds no blocks (its layout stays empty); at most one
    /// per window (kept by [`crate::Session`]).
    Settings,
}

impl TabKind {
    /// `true` for [`TabKind::Blocks`] (serde: the field is left out then).
    pub fn is_blocks(&self) -> bool {
        *self == Self::Blocks
    }
}

impl Tab {
    /// A tab with one block, which is focused.
    pub fn new(id: TabId, name: impl Into<String>, first_block: BlockId) -> Self {
        Self {
            id,
            name: name.into(),
            color: None,
            icon: None,
            kind: TabKind::Blocks,
            layout: Layout::single(first_block),
            focused: Some(first_block),
            magnified: None,
        }
    }

    /// An empty tab of `kind` (for [`TabKind::Settings`]: the settings tab).
    pub fn empty(id: TabId, name: impl Into<String>, kind: TabKind) -> Self {
        Self {
            id,
            name: name.into(),
            color: None,
            icon: None,
            kind,
            layout: Layout::default(),
            focused: None,
            magnified: None,
        }
    }

    /// `false` for tabs that cannot hold blocks (the settings tab).
    pub fn holds_blocks(&self) -> bool {
        self.kind == TabKind::Blocks
    }

    /// Whether the tab has no block.
    pub fn is_empty(&self) -> bool {
        self.layout.is_empty()
    }

    /// Blocks in tab order (= numbering order).
    pub fn blocks(&self) -> Vec<BlockId> {
        self.layout.leaves()
    }

    /// Whether the block is in this tab.
    pub fn contains(&self, id: BlockId) -> bool {
        self.layout.contains(id)
    }

    /// 1-based display number of a block.
    pub fn number_of(&self, id: BlockId) -> Option<usize> {
        self.layout.number_of(id)
    }

    /// Splits `target`, puts `new` on the `direction` side and focuses it. Ends magnify.
    pub fn split_block(
        &mut self,
        target: BlockId,
        direction: Direction,
        new: BlockId,
    ) -> Result<(), LayoutError> {
        self.layout.split(target, direction, new)?;
        self.magnified = None;
        self.focused = Some(new);
        Ok(())
    }

    /// Adds `new` where it fits best (see [`Layout::insert_balanced`]) and focuses it.
    /// Ends magnify.
    pub fn add_block_balanced(
        &mut self,
        new: BlockId,
        area: Rect,
        gap: f32,
    ) -> Result<(), LayoutError> {
        if !self.holds_blocks() {
            return Err(LayoutError::NoBlocksHere);
        }
        self.layout.insert_balanced(new, area, gap)?;
        self.magnified = None;
        self.focused = Some(new);
        Ok(())
    }

    /// Removes a block. If it was focused, the block that takes over its space is focused; if it
    /// was magnified, magnify ends. The tab may become empty; it stays (closing a tab is a
    /// separate, explicit operation).
    pub fn close_block(&mut self, id: BlockId) -> Result<(), LayoutError> {
        let sibling = self.layout.sibling_leaf(id);
        self.layout.remove(id)?;
        if self.magnified == Some(id) {
            self.magnified = None;
        }
        if self.focused == Some(id) || self.focused.is_none() {
            self.focused = sibling.or_else(|| self.layout.leaves().first().copied());
        }
        Ok(())
    }

    /// Focuses `id`. Focusing a block other than the magnified one ends magnify.
    pub fn focus(&mut self, id: BlockId) -> Result<(), LayoutError> {
        if !self.layout.contains(id) {
            return Err(LayoutError::UnknownBlock(id));
        }
        if self.magnified.is_some() && self.magnified != Some(id) {
            self.magnified = None;
        }
        self.focused = Some(id);
        Ok(())
    }

    /// Focuses the neighbour of the focused block in `direction` (geometry-based, see
    /// [`Layout::neighbor`]). Returns the newly focused block, `None` if there is none.
    pub fn focus_direction(
        &mut self,
        direction: Direction,
        area: Rect,
        gap: f32,
    ) -> Option<BlockId> {
        let from = self.focused?;
        let to = self.layout.neighbor(from, direction, area, gap)?;
        self.focus(to).ok()?;
        Some(to)
    }

    /// Focuses the block with the 1-based `number`. Returns it, `None` if there is no such block.
    pub fn focus_number(&mut self, number: usize) -> Option<BlockId> {
        let id = self.layout.block_at_number(number)?;
        self.focus(id).ok()?;
        Some(id)
    }

    /// Turns magnify on for the focused block or off. Returns the new state.
    pub fn toggle_magnify(&mut self) -> bool {
        if self.magnified.is_some() {
            self.magnified = None;
        } else {
            self.magnified = self.focused;
        }
        self.magnified.is_some()
    }

    /// Explicitly sets magnify for `id` (also focuses it) or clears it with `None`.
    pub fn set_magnified(&mut self, id: Option<BlockId>) -> Result<(), LayoutError> {
        match id {
            None => self.magnified = None,
            Some(id) => {
                if !self.layout.contains(id) {
                    return Err(LayoutError::UnknownBlock(id));
                }
                self.focused = Some(id);
                self.magnified = Some(id);
            }
        }
        Ok(())
    }

    /// Puts `new` (a block from another tab) in the place of `old`, which leaves this tab.
    /// Focus and magnify follow: `new` is focused if `old` was (or always with `focus`).
    pub fn replace_block(
        &mut self,
        old: BlockId,
        new: BlockId,
        focus: bool,
    ) -> Result<(), LayoutError> {
        self.layout.replace(old, new)?;
        if self.magnified == Some(old) {
            self.magnified = Some(new);
        }
        if focus || self.focused == Some(old) {
            self.focused = Some(new);
            if self.magnified.is_some() && self.magnified != Some(new) {
                self.magnified = None;
            }
        }
        Ok(())
    }

    /// Drag & drop of a block within the tab, see [`Layout::move_block`]. The moved block is
    /// focused and magnify ends (unless nothing changed because source = target).
    pub fn move_block(
        &mut self,
        id: BlockId,
        target: BlockId,
        zone: DropZone,
    ) -> Result<(), LayoutError> {
        self.layout.move_block(id, target, zone)?;
        if id != target {
            self.magnified = None;
            self.focused = Some(id);
        }
        Ok(())
    }

    /// Drag & drop onto a tab edge within the tab, see [`Layout::move_block_to_edge`]. The block
    /// is focused and magnify ends, unless it is the only block (nothing changes then).
    pub fn move_block_to_edge(&mut self, id: BlockId, dir: Direction) -> Result<(), LayoutError> {
        let single = self.layout.leaves().len() == 1;
        self.layout.move_block_to_edge(id, dir)?;
        if !single {
            self.magnified = None;
            self.focused = Some(id);
        }
        Ok(())
    }

    /// Rearranges all blocks of the tab by [`crate::arrange`] for a tab area of `area` points;
    /// `class_of` says which blocks are small. Magnify ends; the focus stays where it was.
    pub fn auto_arrange(
        &mut self,
        area: Size,
        class_of: impl Fn(BlockId) -> BlockClass,
    ) -> Result<(), LayoutError> {
        if !self.holds_blocks() {
            return Err(LayoutError::NoBlocksHere);
        }
        let blocks: Vec<(BlockId, BlockClass)> = self
            .layout
            .leaves()
            .into_iter()
            .map(|id| (id, class_of(id)))
            .collect();
        self.layout = arrange(&blocks, area);
        self.magnified = None;
        Ok(())
    }

    /// Docks `new` (not in this tab yet) at an edge of the tab and focuses it. Ends magnify.
    pub fn dock_block_at_edge(&mut self, new: BlockId, dir: Direction) -> Result<(), LayoutError> {
        self.layout.dock_at_edge(new, dir)?;
        self.magnified = None;
        self.focused = Some(new);
        Ok(())
    }

    /// What to draw: with magnify just the magnified block filling `area` (no dividers),
    /// otherwise the whole layout.
    pub fn compute(&self, area: Rect, gap: f32) -> (Vec<(BlockId, Rect)>, Vec<Divider>) {
        match self.magnified {
            Some(id) if self.layout.contains(id) => (vec![(id, area)], Vec::new()),
            _ => self.layout.compute(area, gap),
        }
    }

    /// Drags a divider (see [`Layout::drag_divider`]); ignored (`Ok(None)`) while magnified.
    pub fn drag_divider(
        &mut self,
        divider: &Divider,
        point: crate::geom::Point,
        area: Rect,
        gap: f32,
        min: Size,
    ) -> Result<Option<f32>, LayoutError> {
        if self.magnified.is_some() {
            return Ok(None);
        }
        self.layout
            .drag_divider(divider, point, area, gap, min)
            .map(Some)
    }

    /// Repairs focus/magnify after loading; returns true if something was changed.
    pub fn sanitize(&mut self) -> bool {
        let mut changed = false;
        if let Some(f) = self.focused
            && !self.layout.contains(f)
        {
            self.focused = None;
            changed = true;
        }
        if self.focused.is_none() && !self.layout.is_empty() {
            self.focused = self.layout.leaves().first().copied();
            changed = true;
        }
        if let Some(m) = self.magnified
            && (!self.layout.contains(m) || Some(m) != self.focused)
        {
            self.magnified = None;
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn b(n: u64) -> BlockId {
        BlockId(n)
    }

    #[test]
    fn style_roundtrips_and_old_files_load() {
        let mut t = Tab::new(TabId(1), "a", b(1));
        let plain = serde_json::to_string(&t).unwrap();
        assert!(!plain.contains("color") && !plain.contains("icon"));
        // A file written before the fields existed loads with none.
        let old: Tab = serde_json::from_str(&plain).unwrap();
        assert_eq!((old.color, old.icon), (None, None));
        t.color = Some([1, 2, 3]);
        t.icon = Some("star".into());
        let back: Tab = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
    }

    fn area() -> Rect {
        Rect::new(0.0, 0.0, 1000.0, 800.0)
    }

    /// 1 | (2 / 3), focus on 3 (last added).
    fn sample() -> Tab {
        let mut t = Tab::new(TabId(1), "T", b(1));
        t.split_block(b(1), Direction::Right, b(2)).unwrap();
        t.split_block(b(2), Direction::Down, b(3)).unwrap();
        t
    }

    #[test]
    fn new_tab() {
        let t = Tab::new(TabId(1), "x", b(1));
        assert_eq!(t.focused, Some(b(1)));
        assert_eq!(t.blocks(), vec![b(1)]);
        assert_eq!(t.name, "x");
        assert!(!t.is_empty());
    }

    #[test]
    fn split_focuses_new_block() {
        let t = sample();
        assert_eq!(t.focused, Some(b(3)));
        assert_eq!(t.number_of(b(3)), Some(3));
    }

    #[test]
    fn close_focused_focuses_sibling() {
        let mut t = sample();
        t.close_block(b(3)).unwrap();
        assert_eq!(t.focused, Some(b(2)));
        t.focus(b(1)).unwrap();
        t.close_block(b(1)).unwrap();
        assert_eq!(t.focused, Some(b(2)));
        assert_eq!(t.blocks(), vec![b(2)]);
    }

    #[test]
    fn close_unfocused_keeps_focus() {
        let mut t = sample();
        t.close_block(b(1)).unwrap();
        assert_eq!(t.focused, Some(b(3)));
        assert_eq!(t.close_block(b(1)), Err(LayoutError::UnknownBlock(b(1))));
    }

    #[test]
    fn close_last_block_empties_tab() {
        let mut t = Tab::new(TabId(1), "x", b(1));
        t.close_block(b(1)).unwrap();
        assert!(t.is_empty());
        assert_eq!(t.focused, None);
        assert_eq!(t.focus_direction(Direction::Left, area(), 0.0), None);
        assert_eq!(t.focus_number(1), None);
        assert!(!t.toggle_magnify());
    }

    #[test]
    fn replace_block_moves_focus_and_magnify() {
        let mut t = sample();
        t.toggle_magnify();
        t.replace_block(b(3), b(7), false).unwrap();
        assert_eq!((t.focused, t.magnified), (Some(b(7)), Some(b(7))));
        t.replace_block(b(1), b(8), false).unwrap();
        assert_eq!((t.focused, t.magnified), (Some(b(7)), Some(b(7))));
        t.replace_block(b(2), b(9), true).unwrap();
        assert_eq!((t.focused, t.magnified), (Some(b(9)), None));
        assert_eq!(t.blocks(), vec![b(8), b(9), b(7)]);
        assert_eq!(
            t.replace_block(b(2), b(4), true),
            Err(LayoutError::UnknownBlock(b(2)))
        );
    }

    #[test]
    fn focus_unknown_block_errors() {
        let mut t = sample();
        assert_eq!(t.focus(b(9)), Err(LayoutError::UnknownBlock(b(9))));
        assert_eq!(t.focused, Some(b(3)));
    }

    #[test]
    fn focus_by_direction_and_number() {
        let mut t = sample();
        assert_eq!(t.focus_direction(Direction::Up, area(), 4.0), Some(b(2)));
        assert_eq!(t.focus_direction(Direction::Left, area(), 4.0), Some(b(1)));
        assert_eq!(t.focus_direction(Direction::Left, area(), 4.0), None);
        assert_eq!(t.focused, Some(b(1)));
        assert_eq!(t.focus_number(3), Some(b(3)));
        assert_eq!(t.focus_number(4), None);
        assert_eq!(t.focus_number(0), None);
        assert_eq!(t.focused, Some(b(3)));
    }

    #[test]
    fn magnify_toggle_and_focus_change() {
        let mut t = sample();
        assert!(t.toggle_magnify());
        assert_eq!(t.magnified, Some(b(3)));
        let (blocks, dividers) = t.compute(area(), 4.0);
        assert_eq!(blocks, vec![(b(3), area())]);
        assert!(dividers.is_empty());
        // Focusing the magnified block again keeps magnify; another one ends it.
        t.focus(b(3)).unwrap();
        assert_eq!(t.magnified, Some(b(3)));
        t.focus(b(1)).unwrap();
        assert_eq!(t.magnified, None);
        assert!(t.toggle_magnify());
        assert_eq!(t.magnified, Some(b(1)));
        assert!(!t.toggle_magnify());
        assert_eq!(t.magnified, None);
        assert_eq!(t.compute(area(), 4.0).0.len(), 3);
    }

    #[test]
    fn magnified_block_closed_ends_magnify() {
        let mut t = sample();
        t.toggle_magnify();
        t.close_block(b(3)).unwrap();
        assert_eq!(t.magnified, None);
        assert_eq!(t.focused, Some(b(2)));
    }

    #[test]
    fn closing_other_block_keeps_magnify() {
        let mut t = sample();
        t.toggle_magnify();
        t.close_block(b(1)).unwrap();
        assert_eq!(t.magnified, Some(b(3)));
        assert_eq!(t.focused, Some(b(3)));
    }

    #[test]
    fn split_while_magnified_ends_magnify() {
        let mut t = sample();
        t.toggle_magnify();
        t.split_block(b(3), Direction::Right, b(4)).unwrap();
        assert_eq!(t.magnified, None);
        assert_eq!(t.focused, Some(b(4)));
        t.toggle_magnify();
        t.add_block_balanced(b(5), area(), 4.0).unwrap();
        assert_eq!(t.magnified, None);
        assert_eq!(t.focused, Some(b(5)));
    }

    #[test]
    fn set_magnified() {
        let mut t = sample();
        t.set_magnified(Some(b(1))).unwrap();
        assert_eq!((t.focused, t.magnified), (Some(b(1)), Some(b(1))));
        assert_eq!(
            t.set_magnified(Some(b(9))),
            Err(LayoutError::UnknownBlock(b(9)))
        );
        t.set_magnified(None).unwrap();
        assert_eq!(t.magnified, None);
    }

    #[test]
    fn move_block_focuses_moved_and_ends_magnify() {
        let mut t = sample();
        t.toggle_magnify();
        t.move_block(b(1), b(3), DropZone::Center).unwrap();
        assert_eq!(t.magnified, None);
        assert_eq!(t.focused, Some(b(1)));
        assert_eq!(t.blocks(), vec![b(3), b(2), b(1)]);
    }

    #[test]
    fn move_onto_self_changes_nothing() {
        let mut t = sample();
        t.toggle_magnify();
        let before = t.clone();
        t.move_block(b(3), b(3), DropZone::Left).unwrap();
        assert_eq!(t, before);
    }

    #[test]
    fn divider_drag_ignored_while_magnified() {
        let mut t = sample();
        let (_, d) = t.compute(area(), 4.0);
        t.toggle_magnify();
        let r = t
            .drag_divider(
                &d[0],
                crate::geom::Point::new(100.0, 0.0),
                area(),
                4.0,
                Size::default(),
            )
            .unwrap();
        assert_eq!(r, None);
        t.toggle_magnify();
        let r = t
            .drag_divider(
                &d[0],
                crate::geom::Point::new(100.0, 0.0),
                area(),
                4.0,
                Size::default(),
            )
            .unwrap();
        assert!(r.is_some());
    }

    #[test]
    fn sanitize_repairs_state() {
        let mut t = sample();
        t.focused = Some(b(99));
        t.magnified = Some(b(2));
        assert!(t.sanitize());
        assert_eq!(t.focused, Some(b(1)));
        assert_eq!(t.magnified, None);
        assert!(!t.sanitize());
        let mut t = sample();
        t.focused = None;
        t.magnified = Some(b(2));
        assert!(t.sanitize());
        assert_eq!(t.magnified, None);
    }
}
