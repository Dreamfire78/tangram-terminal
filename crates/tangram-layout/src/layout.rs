//! Tiling layout: a binary split tree of blocks, geometry and tree operations.
//!
//! The tree has no UI knowledge. Geometry is computed on demand from an `area` and a `gap`
//! (space between neighbouring blocks); nothing is cached, so the model stays small and
//! serialisable.
//!
//! Conventions:
//! - [`Axis::Horizontal`] places the two children side by side (divider is vertical),
//!   [`Axis::Vertical`] stacks them (divider is horizontal).
//! - `first` is the left / top child, `second` the right / bottom child.
//! - A split's `ratio` is the share of the space (without the gap) given to `first`.
//! - Block *numbers* (1-based, for `focus-1..9` and the number badges) follow the tree order,
//!   i.e. depth first, `first` before `second`. That starts at the top-left block and reads
//!   left-to-right / top-to-bottom within every split.

use crate::geom::{Point, Rect, Size};
use crate::ids::BlockId;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Smallest share a child may get even when no minimum size is requested.
pub const MIN_RATIO: f32 = 0.02;

/// How a split arranges its two children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// Side by side (divider is vertical).
    Horizontal,
    /// Stacked (divider is horizontal).
    Vertical,
}

/// A direction for splitting and focus navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// To the left.
    Left,
    /// To the right.
    Right,
    /// Upwards.
    Up,
    /// Downwards.
    Down,
}

/// Where a dragged block is dropped relative to the target block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropZone {
    /// The left edge strip: the block is docked to the left of the target.
    Left,
    /// The right edge strip: docked to the right of the target.
    Right,
    /// The top edge strip: docked above the target.
    Top,
    /// The bottom edge strip: docked below the target.
    Bottom,
    /// Swap the two blocks.
    Center,
}

impl DropZone {
    /// The side of the target the dropped block goes to; `None` for `Center` (swap).
    pub fn direction(self) -> Option<Direction> {
        match self {
            DropZone::Left => Some(Direction::Left),
            DropZone::Right => Some(Direction::Right),
            DropZone::Top => Some(Direction::Up),
            DropZone::Bottom => Some(Direction::Down),
            DropZone::Center => None,
        }
    }
}

/// Allowed range of the dock edge strip, in percent of the block's width/height per side.
pub const DOCK_EDGE_MIN_PERCENT: u32 = 10;
/// Upper bound of the edge strip, see [`DOCK_EDGE_MIN_PERCENT`].
pub const DOCK_EDGE_MAX_PERCENT: u32 = 40;
/// Default of the dock edge strip.
pub const DOCK_EDGE_DEFAULT_PERCENT: u32 = 20;
/// The swap square: this share of the shorter side of the block, within these bounds (points).
const SWAP_SHARE: f32 = 0.2;
const SWAP_MIN: f32 = 32.0;
const SWAP_MAX: f32 = 96.0;

/// Clamps a configured edge strip to 10..=40 percent.
pub fn clamp_dock_edge_percent(percent: u32) -> u32 {
    percent.clamp(DOCK_EDGE_MIN_PERCENT, DOCK_EDGE_MAX_PERCENT)
}

/// The square in the middle of `target` where dropping swaps two blocks: 20 % of the
/// shorter side, 32..=96 points, never larger than the area inside the edge strips.
pub fn swap_rect(target: Rect, edge_percent: u32) -> Rect {
    let f = clamp_dock_edge_percent(edge_percent) as f32 / 100.0;
    let inner = (target.w * (1.0 - 2.0 * f)).min(target.h * (1.0 - 2.0 * f));
    let side = (target.w.min(target.h) * SWAP_SHARE)
        .clamp(SWAP_MIN, SWAP_MAX)
        .min(inner.max(0.0));
    Rect::new(
        target.x + (target.w - side) / 2.0,
        target.y + (target.h - side) / 2.0,
        side,
        side,
    )
}

/// Determines the drop zone for a mouse position over `target`.
///
/// The outer `edge_percent` (clamped to 10..=40) of each side is an edge strip: dropping there
/// docks next to the block, the nearest edge wins in the corners. The small square in the middle
/// ([`swap_rect`]) is [`DropZone::Center`] (swap). Everything between is a dead zone: `None`,
/// like a point outside `target`.
pub fn drop_zone_at(target: Rect, point: Point, edge_percent: u32) -> Option<DropZone> {
    if !target.contains(point) || target.w <= 0.0 || target.h <= 0.0 {
        return None;
    }
    let f = clamp_dock_edge_percent(edge_percent) as f32 / 100.0;
    let u = (point.x - target.x) / target.w;
    let v = (point.y - target.y) / target.h;
    let in_edge = u < f || u > 1.0 - f || v < f || v > 1.0 - f;
    if !in_edge {
        return swap_rect(target, edge_percent)
            .contains(point)
            .then_some(DropZone::Center);
    }
    let candidates = [
        (u, DropZone::Left),
        (1.0 - u, DropZone::Right),
        (v, DropZone::Top),
        (1.0 - v, DropZone::Bottom),
    ];
    let mut best = candidates[0];
    for c in &candidates[1..] {
        if c.0 < best.0 {
            best = *c;
        }
    }
    Some(best.1)
}

/// A node of the split tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Node {
    /// A block.
    Leaf(BlockId),
    /// Two children side by side or stacked.
    Split {
        /// Direction of the split.
        axis: Axis,
        /// Share of `first`, 0..1.
        ratio: f32,
        /// The left or upper child.
        first: Box<Node>,
        /// The right or lower child.
        second: Box<Node>,
    },
}

/// A draggable divider between the two children of a split.
#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    /// Path from the root to the split (`false` = first child, `true` = second child).
    pub path: Vec<bool>,
    /// Direction of the split this divider belongs to.
    pub axis: Axis,
    /// The gap between the children (hit area for the mouse; as thick as the gap).
    pub rect: Rect,
    /// The area the split divides (both children and the gap).
    pub parent: Rect,
}

impl Divider {
    /// The (unclamped) ratio that puts this divider's centre at `point`.
    ///
    /// Feed the result into [`Layout::set_ratio`], which clamps it.
    pub fn ratio_at(&self, point: Point) -> f32 {
        let p = self.parent;
        let (gap, pos, start, len) = match self.axis {
            Axis::Horizontal => (self.rect.w, point.x, p.x, p.w),
            Axis::Vertical => (self.rect.h, point.y, p.y, p.h),
        };
        let avail = len - gap;
        if avail <= f32::EPSILON {
            return 0.5;
        }
        (pos - gap / 2.0 - start) / avail
    }
}

/// Errors of layout operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    /// The block is not part of the layout.
    UnknownBlock(BlockId),
    /// The block is already part of the layout.
    DuplicateBlock(BlockId),
    /// The path does not point at a split.
    InvalidPath,
    /// The ratio is not a finite number.
    InvalidRatio,
    /// The tab cannot hold blocks (settings tab).
    NoBlocksHere,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBlock(id) => write!(f, "block {id} is not in the layout"),
            Self::DuplicateBlock(id) => write!(f, "block {id} is already in the layout"),
            Self::InvalidPath => write!(f, "path does not point at a split"),
            Self::InvalidRatio => write!(f, "ratio is not a finite number"),
            Self::NoBlocksHere => write!(f, "this tab cannot hold blocks"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// What [`Layout::sanitize`] had to fix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayoutRepairs {
    /// Second and later occurrences of a block id that were removed.
    pub removed_duplicates: Vec<BlockId>,
    /// Number of splits whose ratio was invalid and has been reset/clamped.
    pub fixed_ratios: usize,
}

/// A tiling layout of blocks. Empty (no root) is allowed: a tab whose last block was closed
/// keeps an empty layout.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    root: Option<Node>,
}

impl Layout {
    /// A layout with a single block.
    pub fn single(id: BlockId) -> Self {
        Self {
            root: Some(Node::Leaf(id)),
        }
    }

    /// Wraps an existing tree (not validated; see [`Layout::sanitize`]).
    pub fn from_root(root: Node) -> Self {
        Self { root: Some(root) }
    }

    /// The tree; `None` for a layout without blocks.
    pub fn root(&self) -> Option<&Node> {
        self.root.as_ref()
    }

    /// Whether there is no block.
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Block ids in tree order (= numbering order).
    pub fn leaves(&self) -> Vec<BlockId> {
        fn walk(n: &Node, out: &mut Vec<BlockId>) {
            match n {
                Node::Leaf(id) => out.push(*id),
                Node::Split { first, second, .. } => {
                    walk(first, out);
                    walk(second, out);
                }
            }
        }
        let mut out = Vec::new();
        if let Some(r) = &self.root {
            walk(r, &mut out);
        }
        out
    }

    /// Number of blocks.
    pub fn len(&self) -> usize {
        self.leaves().len()
    }

    /// Whether the block is in this layout.
    pub fn contains(&self, id: BlockId) -> bool {
        self.path_to(id).is_some()
    }

    /// 1-based number of a block in tree order (what the UI shows and `focus-N` uses).
    pub fn number_of(&self, id: BlockId) -> Option<usize> {
        self.leaves().iter().position(|b| *b == id).map(|i| i + 1)
    }

    /// The block with the 1-based number `n`.
    pub fn block_at_number(&self, n: usize) -> Option<BlockId> {
        n.checked_sub(1).and_then(|i| self.leaves().get(i).copied())
    }

    fn path_to(&self, id: BlockId) -> Option<Vec<bool>> {
        fn rec(n: &Node, id: BlockId, path: &mut Vec<bool>) -> bool {
            match n {
                Node::Leaf(b) => *b == id,
                Node::Split { first, second, .. } => {
                    path.push(false);
                    if rec(first, id, path) {
                        return true;
                    }
                    path.pop();
                    path.push(true);
                    if rec(second, id, path) {
                        return true;
                    }
                    path.pop();
                    false
                }
            }
        }
        let mut path = Vec::new();
        if rec(self.root.as_ref()?, id, &mut path) {
            Some(path)
        } else {
            None
        }
    }

    fn node_at(&self, path: &[bool]) -> Option<&Node> {
        let mut node = self.root.as_ref()?;
        for &second in path {
            match node {
                Node::Split {
                    first, second: s, ..
                } => node = if second { s } else { first },
                Node::Leaf(_) => return None,
            }
        }
        Some(node)
    }

    fn node_at_mut(&mut self, path: &[bool]) -> Option<&mut Node> {
        let mut node = self.root.as_mut()?;
        for &second in path {
            match node {
                Node::Split {
                    first, second: s, ..
                } => node = if second { s } else { first },
                Node::Leaf(_) => return None,
            }
        }
        Some(node)
    }

    /// Ratio of the split at `path`.
    pub fn ratio(&self, path: &[bool]) -> Option<f32> {
        match self.node_at(path)? {
            Node::Split { ratio, .. } => Some(*ratio),
            Node::Leaf(_) => None,
        }
    }

    /// Splits `target`; `new` is placed on the `direction` side of it and gets half of its space.
    pub fn split(
        &mut self,
        target: BlockId,
        direction: Direction,
        new: BlockId,
    ) -> Result<(), LayoutError> {
        if self.contains(new) {
            return Err(LayoutError::DuplicateBlock(new));
        }
        let path = self
            .path_to(target)
            .ok_or(LayoutError::UnknownBlock(target))?;
        let node = self
            .node_at_mut(&path)
            .ok_or(LayoutError::UnknownBlock(target))?;
        *node = split_node(target, direction, new);
        Ok(())
    }

    /// Adds the first block of an empty layout. Errors if the layout already has blocks
    /// (use [`Layout::split`] or [`Layout::insert_balanced`] then).
    pub fn set_single(&mut self, id: BlockId) -> Result<(), LayoutError> {
        if let Some(existing) = self.leaves().first() {
            return Err(LayoutError::DuplicateBlock(*existing));
        }
        self.root = Some(Node::Leaf(id));
        Ok(())
    }

    /// Inserts `new` without a given position (like the original's `block:new`): splits the block with
    /// the largest area (the last one on ties) along its longer side, `new` going right/below.
    /// An empty layout gets `new` as its root.
    pub fn insert_balanced(
        &mut self,
        new: BlockId,
        area: Rect,
        gap: f32,
    ) -> Result<(), LayoutError> {
        if self.contains(new) {
            return Err(LayoutError::DuplicateBlock(new));
        }
        if self.root.is_none() {
            self.root = Some(Node::Leaf(new));
            return Ok(());
        }
        let (blocks, _) = self.compute(area, gap);
        let mut best: Option<(BlockId, Rect)> = None;
        for (id, r) in blocks {
            match best {
                Some((_, b)) if r.area() < b.area() => {}
                _ => best = Some((id, r)),
            }
        }
        let (target, rect) = best.ok_or(LayoutError::InvalidPath)?;
        let dir = if rect.w >= rect.h {
            Direction::Right
        } else {
            Direction::Down
        };
        self.split(target, dir, new)
    }

    /// Removes `id`; its sibling subtree takes over the space (and keeps its own ratios).
    pub fn remove(&mut self, id: BlockId) -> Result<(), LayoutError> {
        fn rec(n: Node, id: BlockId, found: &mut bool) -> Option<Node> {
            match n {
                Node::Leaf(b) if b == id && !*found => {
                    *found = true;
                    None
                }
                Node::Leaf(_) => Some(n),
                Node::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } => {
                    let first = rec(*first, id, found);
                    let second = rec(*second, id, found);
                    match (first, second) {
                        (Some(a), Some(b)) => Some(Node::Split {
                            axis,
                            ratio,
                            first: Box::new(a),
                            second: Box::new(b),
                        }),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    }
                }
            }
        }
        let mut found = false;
        if let Some(root) = self.root.take() {
            self.root = rec(root, id, &mut found);
        }
        if found {
            Ok(())
        } else {
            Err(LayoutError::UnknownBlock(id))
        }
    }

    /// The block that would take over the space of `id` when it is removed: the nearest leaf of
    /// its sibling subtree. `None` if `id` is unknown or the only block.
    pub fn sibling_leaf(&self, id: BlockId) -> Option<BlockId> {
        let path = self.path_to(id)?;
        let (last, parent_path) = path.split_last()?;
        let Node::Split { first, second, .. } = self.node_at(parent_path)? else {
            return None;
        };
        // `id` was the second child -> sibling is `first`, its nearest leaf is its last one.
        let (sibling, nearest_is_last) = if *last {
            (first, true)
        } else {
            (second, false)
        };
        let mut n: &Node = sibling;
        loop {
            match n {
                Node::Leaf(b) => return Some(*b),
                Node::Split { first, second, .. } => {
                    n = if nearest_is_last { second } else { first }
                }
            }
        }
    }

    /// Swaps the positions of two blocks (their ratios are untouched).
    pub fn swap(&mut self, a: BlockId, b: BlockId) -> Result<(), LayoutError> {
        if !self.contains(a) {
            return Err(LayoutError::UnknownBlock(a));
        }
        if !self.contains(b) {
            return Err(LayoutError::UnknownBlock(b));
        }
        fn rec(n: &mut Node, a: BlockId, b: BlockId) {
            match n {
                Node::Leaf(id) => {
                    if *id == a {
                        *id = b;
                    } else if *id == b {
                        *id = a;
                    }
                }
                Node::Split { first, second, .. } => {
                    rec(first, a, b);
                    rec(second, a, b);
                }
            }
        }
        if let Some(root) = &mut self.root {
            rec(root, a, b);
        }
        Ok(())
    }

    /// Puts `new` in the place of `old` (same position and ratios); `old` leaves the layout.
    /// Used to swap blocks between two layouts.
    pub fn replace(&mut self, old: BlockId, new: BlockId) -> Result<(), LayoutError> {
        if old == new {
            return if self.contains(old) {
                Ok(())
            } else {
                Err(LayoutError::UnknownBlock(old))
            };
        }
        if self.contains(new) {
            return Err(LayoutError::DuplicateBlock(new));
        }
        let path = self.path_to(old).ok_or(LayoutError::UnknownBlock(old))?;
        let node = self
            .node_at_mut(&path)
            .ok_or(LayoutError::UnknownBlock(old))?;
        *node = Node::Leaf(new);
        Ok(())
    }

    /// Drag & drop: moves `id` next to `target` (edge zones) or swaps both (`Center`).
    /// Dropping a block on itself is a no-op.
    pub fn move_block(
        &mut self,
        id: BlockId,
        target: BlockId,
        zone: DropZone,
    ) -> Result<(), LayoutError> {
        if !self.contains(id) {
            return Err(LayoutError::UnknownBlock(id));
        }
        if !self.contains(target) {
            return Err(LayoutError::UnknownBlock(target));
        }
        if id == target {
            return Ok(());
        }
        let Some(dir) = zone.direction() else {
            return self.swap(id, target);
        };
        self.remove(id)?;
        self.split(target, dir, id)
    }

    /// Number of columns (for `Left`/`Right`) or rows (for `Up`/`Down`) the layout has along that
    /// axis once `exclude` (the block about to be moved) is gone: the most blocks that lie
    /// side by side on any line through the tab, however the tree was built.
    pub fn edge_columns(&self, exclude: Option<BlockId>, dir: Direction) -> usize {
        let mut rest = self.clone();
        if let Some(id) = exclude
            && rest.contains(id)
        {
            let _ = rest.remove(id);
        }
        rest.root
            .as_ref()
            .map_or(0, |n| chain_count(n, dir_axis(dir)))
    }

    /// Docks `new` (not yet in the layout) at the `dir` edge of the whole layout: a new root
    /// split in which `new` takes the share of one column/row ([`edge_dock_share`]) and the
    /// rest keeps its proportions.
    pub fn dock_at_edge(&mut self, new: BlockId, dir: Direction) -> Result<(), LayoutError> {
        if self.contains(new) {
            return Err(LayoutError::DuplicateBlock(new));
        }
        let Some(old) = self.root.take() else {
            self.root = Some(Node::Leaf(new));
            return Ok(());
        };
        let axis = dir_axis(dir);
        let share = edge_dock_share(chain_count(&old, axis));
        let (leaf, old) = (Box::new(Node::Leaf(new)), Box::new(old));
        self.root = Some(if matches!(dir, Direction::Left | Direction::Up) {
            Node::Split {
                axis,
                ratio: share,
                first: leaf,
                second: old,
            }
        } else {
            Node::Split {
                axis,
                ratio: 1.0 - share,
                first: old,
                second: leaf,
            }
        });
        Ok(())
    }

    /// Drag & drop onto a tab edge: moves `id` to the `dir` edge of the whole layout, sized like
    /// one column/row. The only block of the layout stays where it is.
    pub fn move_block_to_edge(&mut self, id: BlockId, dir: Direction) -> Result<(), LayoutError> {
        if !self.contains(id) {
            return Err(LayoutError::UnknownBlock(id));
        }
        if self.leaves().len() == 1 {
            return Ok(());
        }
        self.remove(id)?;
        self.dock_at_edge(id, dir)
    }

    /// Sets the ratio of the split at `path`, clamped so that no block under that split falls
    /// below `min` (width/height), given the layout `area` and `gap`. Returns the applied ratio.
    ///
    /// If the area is too small to honour `min` the ratio is placed proportionally between the
    /// two infeasible bounds. Pass `Size::default()` to only keep [`MIN_RATIO`].
    pub fn set_ratio(
        &mut self,
        path: &[bool],
        ratio: f32,
        area: Rect,
        gap: f32,
        min: Size,
    ) -> Result<f32, LayoutError> {
        if !ratio.is_finite() {
            return Err(LayoutError::InvalidRatio);
        }
        let gap = gap.max(0.0);
        let (lo, hi) = {
            let (rect, node) = self
                .rect_of(path, area, gap)
                .ok_or(LayoutError::InvalidPath)?;
            let Node::Split {
                axis,
                first,
                second,
                ..
            } = node
            else {
                return Err(LayoutError::InvalidPath);
            };
            let len = match axis {
                Axis::Horizontal => rect.w,
                Axis::Vertical => rect.h,
            };
            let avail = len - gap;
            let (mut lo, mut hi) = (MIN_RATIO, 1.0 - MIN_RATIO);
            if avail > f32::EPSILON {
                lo = lo.max(min_extent(first, *axis, min, gap) / avail);
                hi = hi.min(1.0 - min_extent(second, *axis, min, gap) / avail);
            }
            (lo, hi)
        };
        let applied = if lo > hi {
            ((lo + hi) / 2.0).clamp(0.0, 1.0)
        } else {
            ratio.clamp(lo, hi)
        };
        if let Some(Node::Split { ratio: r, .. }) = self.node_at_mut(path) {
            *r = applied;
        }
        Ok(applied)
    }

    /// Convenience for dragging: `divider.ratio_at(point)` followed by [`Layout::set_ratio`].
    pub fn drag_divider(
        &mut self,
        divider: &Divider,
        point: Point,
        area: Rect,
        gap: f32,
        min: Size,
    ) -> Result<f32, LayoutError> {
        self.set_ratio(&divider.path, divider.ratio_at(point), area, gap, min)
    }

    /// The rectangle a node occupies, walking down from `area`.
    fn rect_of(&self, path: &[bool], area: Rect, gap: f32) -> Option<(Rect, &Node)> {
        let mut node = self.root.as_ref()?;
        let mut rect = area;
        for &second in path {
            match node {
                Node::Split {
                    axis,
                    ratio,
                    first,
                    second: s,
                } => {
                    let (a, _, b) = split_rect(rect, *axis, *ratio, gap);
                    if second {
                        rect = b;
                        node = s;
                    } else {
                        rect = a;
                        node = first;
                    }
                }
                Node::Leaf(_) => return None,
            }
        }
        Some((rect, node))
    }

    /// Rectangle of every block (in tree order) and the dividers, with `gap` between blocks.
    pub fn compute(&self, area: Rect, gap: f32) -> (Vec<(BlockId, Rect)>, Vec<Divider>) {
        let gap = gap.max(0.0);
        let mut blocks = Vec::new();
        let mut dividers = Vec::new();
        fn rec(
            n: &Node,
            r: Rect,
            gap: f32,
            path: &mut Vec<bool>,
            blocks: &mut Vec<(BlockId, Rect)>,
            dividers: &mut Vec<Divider>,
        ) {
            match n {
                Node::Leaf(id) => blocks.push((*id, r)),
                Node::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } => {
                    let (a, d, b) = split_rect(r, *axis, *ratio, gap);
                    dividers.push(Divider {
                        path: path.clone(),
                        axis: *axis,
                        rect: d,
                        parent: r,
                    });
                    path.push(false);
                    rec(first, a, gap, path, blocks, dividers);
                    path.pop();
                    path.push(true);
                    rec(second, b, gap, path, blocks, dividers);
                    path.pop();
                }
            }
        }
        if let Some(root) = &self.root {
            rec(root, area, gap, &mut Vec::new(), &mut blocks, &mut dividers);
        }
        (blocks, dividers)
    }

    /// The nearest block from `id` in `direction`, decided by geometry (not tree structure):
    /// candidates lie beyond the edge of `id` and overlap it on the other axis; the smallest
    /// distance wins, then the largest overlap, then tree order. `None` at the border.
    pub fn neighbor(
        &self,
        id: BlockId,
        direction: Direction,
        area: Rect,
        gap: f32,
    ) -> Option<BlockId> {
        const EPS: f32 = 0.5;
        let (blocks, _) = self.compute(area, gap);
        let from = blocks.iter().find(|(b, _)| *b == id)?.1;
        let mut best: Option<(BlockId, f32, f32)> = None; // id, distance, overlap
        for (b, r) in &blocks {
            if *b == id {
                continue;
            }
            let (dist, overlap) = match direction {
                Direction::Right => (r.x - from.right(), from.overlap_y(r)),
                Direction::Left => (from.x - r.right(), from.overlap_y(r)),
                Direction::Down => (r.y - from.bottom(), from.overlap_x(r)),
                Direction::Up => (from.y - r.bottom(), from.overlap_x(r)),
            };
            if dist < -EPS || overlap <= 1e-3 {
                continue;
            }
            let better = match best {
                None => true,
                Some((_, bd, bo)) => {
                    if (dist - bd).abs() <= EPS {
                        overlap > bo + 1e-3
                    } else {
                        dist < bd
                    }
                }
            };
            if better {
                best = Some((*b, dist, overlap));
            }
        }
        best.map(|(b, _, _)| b)
    }

    /// Fixes structural damage after loading: removes duplicate blocks (keeps the first
    /// occurrence) and repairs non-finite or out-of-range ratios.
    pub fn sanitize(&mut self) -> LayoutRepairs {
        let mut repairs = LayoutRepairs::default();
        fn fix_ratios(n: &mut Node, fixed: &mut usize) {
            if let Node::Split {
                ratio,
                first,
                second,
                ..
            } = n
            {
                if !ratio.is_finite() {
                    *ratio = 0.5;
                    *fixed += 1;
                } else if *ratio < MIN_RATIO || *ratio > 1.0 - MIN_RATIO {
                    *ratio = ratio.clamp(MIN_RATIO, 1.0 - MIN_RATIO);
                    *fixed += 1;
                }
                fix_ratios(first, fixed);
                fix_ratios(second, fixed);
            }
        }
        if let Some(root) = &mut self.root {
            fix_ratios(root, &mut repairs.fixed_ratios);
        }
        let mut seen = std::collections::HashSet::new();
        let mut dups = Vec::new();
        for id in self.leaves() {
            if !seen.insert(id) {
                dups.push(id);
            }
        }
        for id in dups {
            if remove_later_occurrence(self, id) {
                repairs.removed_duplicates.push(id);
            }
        }
        repairs
    }
}

/// Removes all but the first occurrence of `id` (used for duplicates).
fn remove_later_occurrence(layout: &mut Layout, id: BlockId) -> bool {
    let count = layout.leaves().iter().filter(|b| **b == id).count();
    if count < 2 {
        return false;
    }
    fn rec(n: Node, id: BlockId, skip: &mut usize) -> Option<Node> {
        match n {
            Node::Leaf(b) if b == id => {
                if *skip > 0 {
                    *skip -= 1;
                    Some(Node::Leaf(b))
                } else {
                    None
                }
            }
            Node::Leaf(_) => Some(n),
            Node::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first = rec(*first, id, skip);
                let second = rec(*second, id, skip);
                match (first, second) {
                    (Some(a), Some(b)) => Some(Node::Split {
                        axis,
                        ratio,
                        first: Box::new(a),
                        second: Box::new(b),
                    }),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            }
        }
    }
    // Keep the first occurrence, drop all the others in one pass.
    let mut skip = 1;
    if let Some(root) = layout.root.take() {
        layout.root = rec(root, id, &mut skip);
    }
    true
}

fn split_node(target: BlockId, direction: Direction, new: BlockId) -> Node {
    let (axis, new_first) = match direction {
        Direction::Left => (Axis::Horizontal, true),
        Direction::Right => (Axis::Horizontal, false),
        Direction::Up => (Axis::Vertical, true),
        Direction::Down => (Axis::Vertical, false),
    };
    let (first, second) = if new_first {
        (new, target)
    } else {
        (target, new)
    };
    Node::Split {
        axis,
        ratio: 0.5,
        first: Box::new(Node::Leaf(first)),
        second: Box::new(Node::Leaf(second)),
    }
}

/// Smallest extent of `node` along `axis` such that every block honours `min`.
fn min_extent(node: &Node, axis: Axis, min: Size, gap: f32) -> f32 {
    match node {
        Node::Leaf(_) => match axis {
            Axis::Horizontal => min.w,
            Axis::Vertical => min.h,
        },
        Node::Split {
            axis: a,
            first,
            second,
            ..
        } => {
            let f = min_extent(first, axis, min, gap);
            let s = min_extent(second, axis, min, gap);
            if *a == axis { f + gap + s } else { f.max(s) }
        }
    }
}

/// The split axis whose children lie side by side along `dir`.
fn dir_axis(dir: Direction) -> Axis {
    match dir {
        Direction::Left | Direction::Right => Axis::Horizontal,
        Direction::Up | Direction::Down => Axis::Vertical,
    }
}

/// The most blocks that lie side by side along `axis` on any line through `node`: splits of
/// that axis add up, a cross split counts its larger side (a line crosses only one of them).
fn chain_count(node: &Node, axis: Axis) -> usize {
    match node {
        Node::Split {
            axis: a,
            first,
            second,
            ..
        } => {
            let (f, g) = (chain_count(first, axis), chain_count(second, axis));
            if *a == axis { f + g } else { f.max(g) }
        }
        Node::Leaf(_) => 1,
    }
}

/// Share of the layout a block docked at a tab edge gets when `columns` columns/rows exist
/// already: one more of the same size.
pub fn edge_dock_share(columns: usize) -> f32 {
    1.0 / (columns.max(1) as f32 + 1.0)
}

/// The rectangle a block docked at the `dir` edge of `area` takes, given the number of
/// columns/rows already there ([`Layout::edge_columns`]); exactly what the layout computes
/// afterwards.
pub fn edge_dock_rect(area: Rect, gap: f32, dir: Direction, columns: usize) -> Rect {
    let share = edge_dock_share(columns);
    let gap = gap.max(0.0);
    match dir {
        Direction::Left | Direction::Up => split_rect(area, dir_axis(dir), share, gap).0,
        Direction::Right | Direction::Down => split_rect(area, dir_axis(dir), 1.0 - share, gap).2,
    }
}

/// Splits `r` into (first, gap, second).
fn split_rect(r: Rect, axis: Axis, ratio: f32, gap: f32) -> (Rect, Rect, Rect) {
    match axis {
        Axis::Horizontal => {
            let avail = (r.w - gap).max(0.0);
            let w1 = avail * ratio;
            (
                Rect::new(r.x, r.y, w1, r.h),
                Rect::new(r.x + w1, r.y, gap, r.h),
                Rect::new(r.x + w1 + gap, r.y, avail - w1, r.h),
            )
        }
        Axis::Vertical => {
            let avail = (r.h - gap).max(0.0);
            let h1 = avail * ratio;
            (
                Rect::new(r.x, r.y, r.w, h1),
                Rect::new(r.x, r.y + h1, r.w, gap),
                Rect::new(r.x, r.y + h1 + gap, r.w, avail - h1),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn b(n: u64) -> BlockId {
        BlockId(n)
    }

    fn area() -> Rect {
        Rect::new(0.0, 0.0, 1004.0, 804.0)
    }

    /// 1 | (2 / 3)
    fn sample() -> Layout {
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Right, b(2)).unwrap();
        l.split(b(2), Direction::Down, b(3)).unwrap();
        l
    }

    fn rect_of(l: &Layout, id: BlockId) -> Rect {
        l.compute(area(), 4.0)
            .0
            .iter()
            .find(|(i, _)| *i == id)
            .unwrap()
            .1
    }

    #[test]
    fn geometry() {
        let l = sample();
        assert_eq!(l.leaves(), vec![b(1), b(2), b(3)]);
        let (blocks, dividers) = l.compute(area(), 4.0);
        assert_eq!(blocks.len(), 3);
        assert_eq!(dividers.len(), 2);
        assert_eq!(blocks[0].1, Rect::new(0.0, 0.0, 500.0, 804.0));
        assert_eq!(blocks[1].1, Rect::new(504.0, 0.0, 500.0, 400.0));
        assert_eq!(blocks[2].1, Rect::new(504.0, 404.0, 500.0, 400.0));
        assert_eq!(dividers[0].path, Vec::<bool>::new());
        assert_eq!(dividers[0].rect, Rect::new(500.0, 0.0, 4.0, 804.0));
        assert_eq!(dividers[1].path, vec![true]);
        assert_eq!(dividers[1].axis, Axis::Vertical);
    }

    #[test]
    fn replace_keeps_position() {
        let mut l = sample();
        let before = rect_of(&l, b(2));
        l.replace(b(2), b(7)).unwrap();
        assert_eq!(l.leaves(), vec![b(1), b(7), b(3)]);
        assert_eq!(rect_of(&l, b(7)), before);
        assert_eq!(l.replace(b(2), b(8)), Err(LayoutError::UnknownBlock(b(2))));
        assert_eq!(
            l.replace(b(1), b(3)),
            Err(LayoutError::DuplicateBlock(b(3)))
        );
        assert_eq!(l.replace(b(1), b(1)), Ok(()));
        assert_eq!(l.replace(b(9), b(9)), Err(LayoutError::UnknownBlock(b(9))));
    }

    #[test]
    fn empty_layout() {
        let mut l = Layout::default();
        assert!(l.is_empty());
        let (b_, d) = l.compute(area(), 4.0);
        assert!(b_.is_empty() && d.is_empty());
        assert_eq!(
            l.split(b(1), Direction::Left, b(2)),
            Err(LayoutError::UnknownBlock(b(1)))
        );
        assert_eq!(l.remove(b(1)), Err(LayoutError::UnknownBlock(b(1))));
        l.set_single(b(1)).unwrap();
        assert_eq!(l.set_single(b(2)), Err(LayoutError::DuplicateBlock(b(1))));
        assert_eq!(l.len(), 1);
    }

    #[test]
    fn split_directions() {
        for (dir, expected) in [
            (Direction::Left, vec![b(2), b(1)]),
            (Direction::Right, vec![b(1), b(2)]),
            (Direction::Up, vec![b(2), b(1)]),
            (Direction::Down, vec![b(1), b(2)]),
        ] {
            let mut l = Layout::single(b(1));
            l.split(b(1), dir, b(2)).unwrap();
            assert_eq!(l.leaves(), expected, "{dir:?}");
            let ax = match dir {
                Direction::Left | Direction::Right => Axis::Horizontal,
                _ => Axis::Vertical,
            };
            let (_, d) = l.compute(area(), 0.0);
            assert_eq!(d[0].axis, ax);
        }
        let mut l = sample();
        assert_eq!(
            l.split(b(2), Direction::Up, b(1)),
            Err(LayoutError::DuplicateBlock(b(1)))
        );
        assert_eq!(
            l.split(b(99), Direction::Up, b(7)),
            Err(LayoutError::UnknownBlock(b(99)))
        );
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn remove_blocks() {
        let mut l = sample();
        l.set_ratio(&[true], 0.25, area(), 4.0, Size::default())
            .unwrap();
        l.remove(b(1)).unwrap();
        // The right column is now the root and keeps its ratio.
        assert_eq!(l.ratio(&[]), Some(0.25));
        assert_eq!(l.leaves(), vec![b(2), b(3)]);
        l.remove(b(3)).unwrap();
        assert_eq!(l.root(), Some(&Node::Leaf(b(2))));
        l.remove(b(2)).unwrap();
        assert!(l.is_empty());
        assert_eq!(l.remove(b(2)), Err(LayoutError::UnknownBlock(b(2))));
    }

    #[test]
    fn sibling_leaf_is_nearest() {
        let l = sample(); // 1 | (2 / 3)
        assert_eq!(l.sibling_leaf(b(1)), Some(b(2)));
        assert_eq!(l.sibling_leaf(b(2)), Some(b(3)));
        assert_eq!(l.sibling_leaf(b(3)), Some(b(2)));
        let mut l2 = Layout::single(b(1));
        l2.split(b(1), Direction::Right, b(2)).unwrap();
        l2.split(b(1), Direction::Down, b(3)).unwrap(); // (1/3) | 2
        assert_eq!(l2.sibling_leaf(b(2)), Some(b(3))); // nearest = last of left column
        assert_eq!(l2.sibling_leaf(b(99)), None);
        assert_eq!(Layout::single(b(1)).sibling_leaf(b(1)), None);
    }

    #[test]
    fn numbering() {
        let l = sample();
        assert_eq!(l.number_of(b(1)), Some(1));
        assert_eq!(l.number_of(b(3)), Some(3));
        assert_eq!(l.number_of(b(9)), None);
        assert_eq!(l.block_at_number(2), Some(b(2)));
        assert_eq!(l.block_at_number(0), None);
        assert_eq!(l.block_at_number(4), None);
    }

    #[test]
    fn ratio_clamped_without_min() {
        let mut l = sample();
        let r = l
            .set_ratio(&[], -3.0, area(), 4.0, Size::default())
            .unwrap();
        assert_eq!(r, MIN_RATIO);
        let r = l.set_ratio(&[], 7.0, area(), 4.0, Size::default()).unwrap();
        assert_eq!(r, 1.0 - MIN_RATIO);
        assert_eq!(
            l.set_ratio(&[], f32::NAN, area(), 4.0, Size::default()),
            Err(LayoutError::InvalidRatio)
        );
        assert_eq!(
            l.set_ratio(&[false], 0.5, area(), 4.0, Size::default()),
            Err(LayoutError::InvalidPath)
        );
        assert_eq!(
            l.set_ratio(&[true, true], 0.5, area(), 4.0, Size::default()),
            Err(LayoutError::InvalidPath)
        );
    }

    #[test]
    fn ratio_respects_min_size() {
        let mut l = sample();
        let min = Size::new(100.0, 50.0);
        // Root split: avail = 1000. Left must be >= 100 -> 0.1; right (2/3 stacked) >= 100 wide.
        let r = l.set_ratio(&[], 0.0, area(), 4.0, min).unwrap();
        assert!((r - 0.1).abs() < 1e-6);
        let r = l.set_ratio(&[], 1.0, area(), 4.0, min).unwrap();
        assert!((r - 0.9).abs() < 1e-6);
        assert!(rect_of(&l, b(1)).w >= 100.0 - 1e-3);
        // Vertical split on the right: avail = 800 -> at least 50 px each.
        let r = l.set_ratio(&[true], 0.0, area(), 4.0, min).unwrap();
        assert!((r - 50.0 / 800.0).abs() < 1e-6);
        assert!(rect_of(&l, b(2)).h >= 50.0 - 1e-3);
    }

    #[test]
    fn min_size_accounts_for_nested_splits() {
        // (1 | 2) | 3: the left subtree needs 2*min.w + gap.
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Right, b(2)).unwrap();
        l.split(b(1), Direction::Left, b(3)).unwrap(); // (3|1) | 2 -> root first is a split
        let min = Size::new(100.0, 50.0);
        let r = l.set_ratio(&[], 1.0, area(), 4.0, min).unwrap();
        // first needs 100+4+100 = 204; second needs 100; avail 1000 -> hi = 0.9.
        assert!((r - 0.9).abs() < 1e-6, "{r}");
        let r = l.set_ratio(&[], 0.0, area(), 4.0, min).unwrap();
        assert!((r - 0.204).abs() < 1e-6, "{r}");
        // Perpendicular nesting uses max, not sum: horizontal split of two stacked pairs.
        let mut m = Layout::single(b(1));
        m.split(b(1), Direction::Right, b(2)).unwrap();
        m.split(b(1), Direction::Down, b(3)).unwrap();
        let r = m.set_ratio(&[], 0.0, area(), 4.0, min).unwrap();
        assert!((r - 0.1).abs() < 1e-6, "{r}");
    }

    #[test]
    fn infeasible_min_size_does_not_panic() {
        let mut l = sample();
        let tiny = Rect::new(0.0, 0.0, 150.0, 100.0);
        let r = l
            .set_ratio(&[], 0.9, tiny, 4.0, Size::new(100.0, 100.0))
            .unwrap();
        assert!((0.0..=1.0).contains(&r));
        // Degenerate area.
        let r = l
            .set_ratio(
                &[],
                0.3,
                Rect::new(0.0, 0.0, 0.0, 0.0),
                4.0,
                Size::new(10.0, 10.0),
            )
            .unwrap();
        assert!(r.is_finite());
    }

    #[test]
    fn divider_drag() {
        let mut l = sample();
        let (_, dividers) = l.compute(area(), 4.0);
        let d = dividers[0].clone();
        let r = d.ratio_at(Point::new(252.0, 10.0));
        assert!((r - 0.25).abs() < 1e-4, "{r}");
        l.drag_divider(&d, Point::new(252.0, 10.0), area(), 4.0, Size::default())
            .unwrap();
        assert_eq!(rect_of(&l, b(1)).w, 250.0);
        // Dragging beyond the window is clamped by the minimum size.
        l.drag_divider(
            &d,
            Point::new(-500.0, 0.0),
            area(),
            4.0,
            Size::new(80.0, 40.0),
        )
        .unwrap();
        assert!(rect_of(&l, b(1)).w >= 80.0 - 1e-3);
        // Zero gap and degenerate area.
        let z = Divider {
            path: vec![],
            axis: Axis::Horizontal,
            rect: Rect::new(0.0, 0.0, 4.0, 10.0),
            parent: Rect::new(0.0, 0.0, 4.0, 10.0),
        };
        assert_eq!(z.ratio_at(Point::new(1.0, 1.0)), 0.5);
    }

    #[test]
    fn neighbor_by_geometry() {
        // 1 | (2 / 3); left block touches both right blocks.
        let l = sample();
        let a = area();
        assert_eq!(l.neighbor(b(1), Direction::Right, a, 4.0), Some(b(2)));
        assert_eq!(l.neighbor(b(2), Direction::Down, a, 4.0), Some(b(3)));
        assert_eq!(l.neighbor(b(3), Direction::Up, a, 4.0), Some(b(2)));
        assert_eq!(l.neighbor(b(3), Direction::Left, a, 4.0), Some(b(1)));
        assert_eq!(l.neighbor(b(2), Direction::Left, a, 4.0), Some(b(1)));
        assert_eq!(l.neighbor(b(1), Direction::Left, a, 4.0), None);
        assert_eq!(l.neighbor(b(1), Direction::Up, a, 4.0), None);
        assert_eq!(l.neighbor(b(3), Direction::Right, a, 4.0), None);
        assert_eq!(l.neighbor(b(99), Direction::Right, a, 4.0), None);
    }

    #[test]
    fn neighbor_prefers_larger_overlap_not_tree_order() {
        // (1/2) | 3 where the left split is 90/10: from 3, Left must pick 1 (large overlap)
        // even though... and with 10/90 it must pick 2.
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Right, b(3)).unwrap();
        l.split(b(1), Direction::Down, b(2)).unwrap();
        l.set_ratio(&[false], 0.9, area(), 0.0, Size::default())
            .unwrap();
        assert_eq!(l.neighbor(b(3), Direction::Left, area(), 0.0), Some(b(1)));
        l.set_ratio(&[false], 0.1, area(), 0.0, Size::default())
            .unwrap();
        // Both overlap 3 fully on the y axis only partly: 2 is bigger now.
        assert_eq!(l.neighbor(b(3), Direction::Left, area(), 0.0), Some(b(2)));
    }

    #[test]
    fn neighbor_uses_geometry_across_branches() {
        // Left column (1/2), right column (3/4); 2 -> Right must be 4 (not tree sibling).
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Right, b(3)).unwrap();
        l.split(b(1), Direction::Down, b(2)).unwrap();
        l.split(b(3), Direction::Down, b(4)).unwrap();
        assert_eq!(l.neighbor(b(2), Direction::Right, area(), 4.0), Some(b(4)));
        assert_eq!(l.neighbor(b(1), Direction::Right, area(), 4.0), Some(b(3)));
        assert_eq!(l.neighbor(b(4), Direction::Up, area(), 4.0), Some(b(3)));
        assert_eq!(l.neighbor(b(4), Direction::Left, area(), 4.0), Some(b(2)));
    }

    #[test]
    fn drop_zones() {
        // 400 x 200, edge 20 %: strips 80 px left/right, 40 px top/bottom; swap square 40 px.
        let r = Rect::new(0.0, 0.0, 400.0, 200.0);
        let z = |x, y| drop_zone_at(r, Point::new(x, y), 20);
        assert_eq!(z(200.0, 100.0), Some(DropZone::Center));
        assert_eq!(z(10.0, 100.0), Some(DropZone::Left));
        assert_eq!(z(79.0, 100.0), Some(DropZone::Left));
        assert_eq!(z(390.0, 100.0), Some(DropZone::Right));
        assert_eq!(z(200.0, 5.0), Some(DropZone::Top));
        assert_eq!(z(200.0, 39.0), Some(DropZone::Top));
        assert_eq!(z(200.0, 195.0), Some(DropZone::Bottom));
        // Corner: nearest edge in relative terms (u=0.01 vs v=0.1).
        assert_eq!(z(4.0, 20.0), Some(DropZone::Left));
        assert_eq!(z(40.0, 2.0), Some(DropZone::Top));
        // Dead zone between the strips and the swap square.
        assert_eq!(z(100.0, 100.0), None);
        assert_eq!(z(200.0, 60.0), None);
        assert_eq!(z(300.0, 140.0), None);
        // Swap square: 180..220 x 80..120.
        assert_eq!(z(181.0, 81.0), Some(DropZone::Center));
        assert_eq!(z(219.0, 119.0), Some(DropZone::Center));
        assert_eq!(z(225.0, 100.0), None);
        assert_eq!(z(-1.0, 5.0), None);
        assert_eq!(z(400.0, 5.0), None);
        assert_eq!(
            drop_zone_at(Rect::new(0.0, 0.0, 0.0, 0.0), Point::new(0.0, 0.0), 20),
            None
        );
    }

    #[test]
    fn drop_zone_edge_percent_is_clamped() {
        let r = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        // 10 %: strip 100 px; 40 %: strip 400 px; out of range clamps.
        let z = |x, pct| drop_zone_at(r, Point::new(x, 500.0), pct);
        assert_eq!(z(99.0, 10), Some(DropZone::Left));
        assert_eq!(z(101.0, 10), None);
        assert_eq!(z(399.0, 40), Some(DropZone::Left));
        assert_eq!(z(401.0, 40), None);
        assert_eq!(z(99.0, 0), z(99.0, 10));
        assert_eq!(z(101.0, 0), None);
        assert_eq!(z(399.0, 90), Some(DropZone::Left));
        assert_eq!(z(401.0, 90), None);
        assert_eq!(clamp_dock_edge_percent(5), 10);
        assert_eq!(clamp_dock_edge_percent(25), 25);
        assert_eq!(clamp_dock_edge_percent(99), 40);
    }

    #[test]
    fn swap_rect_size_limits() {
        // Large block: 20 % of 1000 = 200 -> capped at 96, centred.
        let big = swap_rect(Rect::new(0.0, 0.0, 2000.0, 1000.0), 20);
        assert_eq!((big.w, big.h), (96.0, 96.0));
        assert_eq!((big.x, big.y), (952.0, 452.0));
        // Small block: 20 % of 100 = 20 -> at least 32.
        let small = swap_rect(Rect::new(10.0, 10.0, 300.0, 100.0), 20);
        assert_eq!((small.w, small.h), (32.0, 32.0));
        // Never larger than the area inside the strips (40 % edges of 60 px: 12 px).
        let tiny = swap_rect(Rect::new(0.0, 0.0, 60.0, 60.0), 40);
        assert!((tiny.w - 12.0).abs() < 1e-3 && (tiny.h - 12.0).abs() < 1e-3);
        // A point in the middle of a tiny block still swaps; the rest is edge strips.
        let r = Rect::new(0.0, 0.0, 60.0, 60.0);
        assert_eq!(
            drop_zone_at(r, Point::new(30.0, 30.0), 40),
            Some(DropZone::Center)
        );
    }

    #[test]
    fn move_block_zones() {
        let mut l = sample();
        l.move_block(b(3), b(1), DropZone::Left).unwrap();
        assert_eq!(l.leaves(), vec![b(3), b(1), b(2)]);
        let mut l = sample();
        l.move_block(b(1), b(3), DropZone::Top).unwrap();
        // 2 / (1 / 3) as a column.
        assert_eq!(l.leaves(), vec![b(2), b(1), b(3)]);
        assert_eq!(l.neighbor(b(1), Direction::Up, area(), 0.0), Some(b(2)));
        let mut l = sample();
        l.move_block(b(1), b(2), DropZone::Bottom).unwrap();
        assert_eq!(l.leaves(), vec![b(2), b(1), b(3)]);
        let mut l = sample();
        l.move_block(b(2), b(1), DropZone::Right).unwrap();
        assert_eq!(l.leaves(), vec![b(1), b(2), b(3)]);
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn move_block_swap_and_self() {
        let mut l = sample();
        l.move_block(b(1), b(3), DropZone::Center).unwrap();
        assert_eq!(l.leaves(), vec![b(3), b(2), b(1)]);
        let before = sample();
        let mut l = sample();
        for zone in [
            DropZone::Center,
            DropZone::Left,
            DropZone::Right,
            DropZone::Top,
            DropZone::Bottom,
        ] {
            l.move_block(b(2), b(2), zone).unwrap();
            assert_eq!(l, before);
        }
        assert_eq!(
            l.move_block(b(9), b(2), DropZone::Left),
            Err(LayoutError::UnknownBlock(b(9)))
        );
        assert_eq!(
            l.move_block(b(1), b(9), DropZone::Left),
            Err(LayoutError::UnknownBlock(b(9)))
        );
        assert_eq!(l, before);
        // Single block: self drop is fine.
        let mut s = Layout::single(b(1));
        s.move_block(b(1), b(1), DropZone::Left).unwrap();
        assert_eq!(s.leaves(), vec![b(1)]);
    }

    #[test]
    fn move_block_onto_sibling_collapses_parent() {
        // 1 | 2, drop 1 on bottom of 2 -> 2 / 1
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Right, b(2)).unwrap();
        l.move_block(b(1), b(2), DropZone::Bottom).unwrap();
        assert_eq!(l.leaves(), vec![b(2), b(1)]);
        let (_, d) = l.compute(area(), 0.0);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].axis, Axis::Vertical);
    }

    #[test]
    fn balanced_insert() {
        let a = Rect::new(0.0, 0.0, 800.0, 600.0);
        let mut l = Layout::default();
        l.insert_balanced(b(1), a, 0.0).unwrap();
        assert_eq!(l.leaves(), vec![b(1)]);
        l.insert_balanced(b(2), a, 0.0).unwrap(); // wide -> side by side
        assert_eq!(l.compute(a, 0.0).1[0].axis, Axis::Horizontal);
        l.insert_balanced(b(3), a, 0.0).unwrap(); // tie: last (2) split, 400x600 -> stacked
        assert_eq!(l.leaves(), vec![b(1), b(2), b(3)]);
        assert_eq!(l.neighbor(b(2), Direction::Down, a, 0.0), Some(b(3)));
        l.insert_balanced(b(4), a, 0.0).unwrap(); // 1 is largest (400x600)
        assert_eq!(l.leaves(), vec![b(1), b(4), b(2), b(3)]);
        assert_eq!(l.neighbor(b(1), Direction::Down, a, 0.0), Some(b(4)));
        assert_eq!(
            l.insert_balanced(b(4), a, 0.0),
            Err(LayoutError::DuplicateBlock(b(4)))
        );
    }

    #[test]
    fn balanced_insert_picks_largest_block() {
        let a = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Right, b(2)).unwrap();
        l.set_ratio(&[], 0.8, a, 0.0, Size::default()).unwrap();
        l.insert_balanced(b(3), a, 0.0).unwrap();
        // 1 is 800x1000 -> split stacked.
        assert_eq!(l.neighbor(b(1), Direction::Down, a, 0.0), Some(b(3)));
    }

    #[test]
    fn sanitize_fixes_ratios_and_duplicates() {
        let mut l = Layout::from_root(Node::Split {
            axis: Axis::Horizontal,
            ratio: f32::NAN,
            first: Box::new(Node::Leaf(b(1))),
            second: Box::new(Node::Split {
                axis: Axis::Vertical,
                ratio: 5.0,
                first: Box::new(Node::Leaf(b(2))),
                second: Box::new(Node::Leaf(b(1))),
            }),
        });
        let rep = l.sanitize();
        assert_eq!(rep.fixed_ratios, 2);
        assert_eq!(rep.removed_duplicates, vec![b(1)]);
        assert_eq!(l.leaves(), vec![b(1), b(2)]);
        assert_eq!(l.ratio(&[]), Some(0.5));
        assert_eq!(l.sanitize(), LayoutRepairs::default());
        // Triple duplicate keeps exactly one.
        let mut t = Layout::from_root(Node::Split {
            axis: Axis::Horizontal,
            ratio: 0.5,
            first: Box::new(Node::Leaf(b(7))),
            second: Box::new(Node::Split {
                axis: Axis::Horizontal,
                ratio: 0.5,
                first: Box::new(Node::Leaf(b(7))),
                second: Box::new(Node::Leaf(b(7))),
            }),
        });
        t.sanitize();
        assert_eq!(t.leaves(), vec![b(7)]);
    }

    #[test]
    fn serde_roundtrip() {
        let mut l = sample();
        l.set_ratio(&[], 0.3, area(), 4.0, Size::default()).unwrap();
        let s = serde_json::to_string(&l).unwrap();
        let back: Layout = serde_json::from_str(&s).unwrap();
        assert_eq!(l, back);
    }

    /// Three columns side by side, the middle one split in two rows.
    fn three_columns() -> Layout {
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Right, b(2)).unwrap();
        l.split(b(2), Direction::Right, b(3)).unwrap();
        l.split(b(2), Direction::Down, b(4)).unwrap();
        l
    }

    #[test]
    fn edge_columns_counts_the_chain_along_the_axis() {
        let l = three_columns();
        assert_eq!(l.edge_columns(None, Direction::Left), 3);
        assert_eq!(l.edge_columns(None, Direction::Right), 3);
        // Rows: the middle column has two blocks above each other.
        assert_eq!(l.edge_columns(None, Direction::Up), 2);
        // Without the block that is alone in its column there are two columns.
        assert_eq!(l.edge_columns(Some(b(1)), Direction::Left), 2);
        // A block that shares its column does not change the count.
        assert_eq!(l.edge_columns(Some(b(2)), Direction::Left), 3);
        // A single block and an unknown block.
        let one = Layout::single(b(1));
        assert_eq!(one.edge_columns(None, Direction::Left), 1);
        assert_eq!(one.edge_columns(Some(b(1)), Direction::Left), 0);
        assert_eq!(one.edge_columns(Some(b(9)), Direction::Up), 1);
        assert_eq!(Layout::default().edge_columns(None, Direction::Up), 0);
        // Nested splits of the same direction are flattened.
        let mut n = Layout::single(b(1));
        n.split(b(1), Direction::Down, b(2)).unwrap();
        n.split(b(2), Direction::Down, b(3)).unwrap();
        assert_eq!(n.edge_columns(None, Direction::Down), 3);
        assert_eq!(n.edge_columns(None, Direction::Left), 1);
    }

    /// 3x2 built row by row: 1 2 3 / 4 5 6.
    fn grid_by_rows() -> Layout {
        let mut l = Layout::single(b(1));
        l.split(b(1), Direction::Down, b(4)).unwrap();
        l.split(b(1), Direction::Right, b(2)).unwrap();
        l.split(b(2), Direction::Right, b(3)).unwrap();
        l.split(b(4), Direction::Right, b(5)).unwrap();
        l.split(b(5), Direction::Right, b(6)).unwrap();
        l
    }

    #[test]
    fn three_by_two_counts_three_columns_and_two_rows_either_way() {
        let rows = grid_by_rows();
        assert_eq!(rows.leaves().len(), 6);
        assert_eq!(rows.edge_columns(None, Direction::Left), 3);
        assert_eq!(rows.edge_columns(None, Direction::Right), 3);
        assert_eq!(rows.edge_columns(None, Direction::Up), 2);
        // Column by column: the root splits side by side, each column has two rows.
        let mut cols = Layout::single(b(1));
        cols.split(b(1), Direction::Right, b(2)).unwrap();
        cols.split(b(2), Direction::Right, b(3)).unwrap();
        for id in [1, 2, 3] {
            cols.split(b(id), Direction::Down, b(id + 3)).unwrap();
        }
        assert_eq!(cols.edge_columns(None, Direction::Left), 3);
        assert_eq!(cols.edge_columns(None, Direction::Down), 2);
        // Docked left in the row-wise grid (block 6 leaves its row, so 3 columns remain):
        // a quarter of the width over the full height.
        let mut l = rows;
        assert_eq!(l.edge_columns(Some(b(6)), Direction::Left), 3);
        l.move_block_to_edge(b(6), Direction::Left).unwrap();
        let r = rect_of(&l, b(6));
        assert_eq!(r.h, area().h);
        assert!((r.w - (area().w - 4.0) / 4.0).abs() < 0.01);
    }

    #[test]
    fn edge_share_is_one_more_column() {
        assert_eq!(edge_dock_share(0), 0.5);
        assert_eq!(edge_dock_share(1), 0.5);
        assert_eq!(edge_dock_share(2), 1.0 / 3.0);
        assert_eq!(edge_dock_share(3), 0.25);
    }

    #[test]
    fn dock_at_edge_takes_a_column_and_keeps_proportions() {
        let mut l = three_columns();
        let before = (
            rect_of(&l, b(1)).w,
            rect_of(&l, b(2)).w,
            rect_of(&l, b(3)).w,
        );
        l.dock_at_edge(b(5), Direction::Left).unwrap();
        let area = area();
        let r5 = rect_of(&l, b(5));
        assert_eq!((r5.x, r5.y, r5.h), (0.0, 0.0, area.h));
        // A quarter of the width without gap.
        assert!((r5.w - (area.w - 4.0) * 0.25).abs() < 0.01);
        assert_eq!(
            edge_dock_rect(area, 4.0, Direction::Left, 3),
            r5,
            "the preview rectangle is the final one"
        );
        // The others moved right together, keeping their proportions (up to the gaps).
        let after = (
            rect_of(&l, b(1)).w,
            rect_of(&l, b(2)).w,
            rect_of(&l, b(3)).w,
        );
        assert!(after.2 < before.2);
        assert!((after.0 / after.1 - before.0 / before.1).abs() < 0.05);
        assert!((after.1 / after.2 - before.1 / before.2).abs() < 0.05);
        assert_eq!(l.leaves().len(), 5);
    }

    #[test]
    fn dock_at_every_edge() {
        for dir in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            let mut l = three_columns();
            let columns = l.edge_columns(None, dir);
            l.dock_at_edge(b(9), dir).unwrap();
            let (got, want) = (rect_of(&l, b(9)), edge_dock_rect(area(), 4.0, dir, columns));
            assert!(
                (got.x - want.x).abs() < 0.01
                    && (got.y - want.y).abs() < 0.01
                    && (got.w - want.w).abs() < 0.01
                    && (got.h - want.h).abs() < 0.01,
                "{dir:?}: {got:?} vs {want:?}"
            );
        }
        let (full_w, full_h) = (area().w, area().h);
        let mut l = three_columns();
        l.dock_at_edge(b(9), Direction::Down).unwrap();
        let r = rect_of(&l, b(9));
        assert_eq!((r.x, r.w), (0.0, full_w));
        // Two rows so far (the middle column): the new one gets a third of the height.
        assert!((r.h - (full_h - 4.0) / 3.0).abs() < 0.01);
        assert!((r.y + r.h - full_h).abs() < 0.01);
        let mut l = three_columns();
        l.dock_at_edge(b(9), Direction::Right).unwrap();
        let r = rect_of(&l, b(9));
        assert!((r.x + r.w - full_w).abs() < 0.01 && r.h == full_h);
    }

    #[test]
    fn dock_at_edge_of_empty_and_duplicates() {
        let mut l = Layout::default();
        l.dock_at_edge(b(1), Direction::Left).unwrap();
        assert_eq!(l.leaves(), vec![b(1)]);
        assert_eq!(
            l.dock_at_edge(b(1), Direction::Up),
            Err(LayoutError::DuplicateBlock(b(1)))
        );
        l.dock_at_edge(b(2), Direction::Right).unwrap();
        assert_eq!(l.ratio(&[]), Some(0.5));
    }

    #[test]
    fn move_block_to_edge_uses_the_columns_without_the_block() {
        // Block 1 is a column of its own: moved to the right edge, two columns remain, so it
        // gets a third.
        let mut l = three_columns();
        l.move_block_to_edge(b(1), Direction::Right).unwrap();
        let r = rect_of(&l, b(1));
        assert!((r.w - (area().w - 4.0) / 3.0).abs() < 0.01);
        assert_eq!(r.h, area().h);
        assert_eq!(l.leaves().len(), 4);
        // A block of a two-row column moves to the left over the full height.
        let mut l = three_columns();
        l.move_block_to_edge(b(4), Direction::Left).unwrap();
        assert_eq!(rect_of(&l, b(4)).h, area().h);
        assert_eq!(rect_of(&l, b(2)).h, area().h);
    }

    #[test]
    fn move_block_to_edge_special_cases() {
        // The only block stays.
        let mut one = Layout::single(b(1));
        one.move_block_to_edge(b(1), Direction::Left).unwrap();
        assert_eq!(one, Layout::single(b(1)));
        assert_eq!(
            one.move_block_to_edge(b(7), Direction::Left),
            Err(LayoutError::UnknownBlock(b(7)))
        );
        // Already the edge column: it is resized to one column, nothing else changes.
        let mut l = three_columns();
        let order = l.leaves();
        l.move_block_to_edge(b(1), Direction::Left).unwrap();
        assert_eq!(l.leaves(), order);
        assert!((rect_of(&l, b(1)).w - (area().w - 4.0) / 3.0).abs() < 0.01);
    }
}
