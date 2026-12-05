//! "Arrange blocks automatically": a pure function from the blocks of a tab (in reading order,
//! each with a size class) and the area they live in to a new tree.
//!
//! Small blocks (system, directory, processes) share a side strip: a narrow column on the right
//! of a wide area, a flat row at the bottom of a tall one. All other blocks fill the rest as an
//! even grid of rows whose block counts differ by at most one.

use crate::{Axis, BlockId, Layout, Node, Size};

/// How much room a block wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockClass {
    /// Fine in a small cell (system, directory, processes).
    Small,
    /// Wants a share of the main area (terminal, editor, RDP, log, connections, settings ...).
    Large,
}

/// Share of the area the strip of small blocks takes by default.
pub const STRIP_DEFAULT_SHARE: f32 = 0.25;
/// The column on the right is at least this many points wide (while the share stays below the
/// cap) ...
pub const STRIP_MIN_WIDTH: f32 = 260.0;
/// ... and the row at the bottom at least this many points high.
pub const STRIP_MIN_HEIGHT: f32 = 170.0;
/// The strip never takes more than this share of the area, so the large blocks keep the bigger
/// part.
pub const STRIP_MAX_SHARE: f32 = 0.4;

/// The aspect ratio (width / height) a grid cell should come close to. Square-ish cells keep
/// terminals usable in both directions: 4 blocks make 2x2, 3 blocks in a wide area stand side
/// by side.
const IDEAL_CELL_ASPECT: f32 = 1.0;

/// Share of the strip for `extent` points along its split axis.
fn strip_share(extent: f32, min_points: f32) -> f32 {
    if extent <= 0.0 {
        return STRIP_DEFAULT_SHARE;
    }
    (min_points / extent).clamp(STRIP_DEFAULT_SHARE, STRIP_MAX_SHARE)
}

/// Splits `n` blocks over `rows` rows as evenly as possible; bigger rows come first.
fn row_counts(n: usize, rows: usize) -> Vec<usize> {
    let (base, extra) = (n / rows, n % rows);
    (0..rows).map(|r| base + usize::from(r < extra)).collect()
}

/// Worst deviation (in the log of the aspect ratio) of a cell from the ideal one.
fn grid_badness(counts: &[usize], area: Size) -> f32 {
    let rows = counts.len() as f32;
    counts
        .iter()
        .map(|&k| {
            let aspect = (area.w / k as f32) / (area.h / rows).max(1.0);
            (aspect.max(1e-3) / IDEAL_CELL_ASPECT).ln().abs()
        })
        .fold(0.0, f32::max)
}

/// The row counts that suit `area` best (fewest rows on ties).
fn best_rows(n: usize, area: Size) -> Vec<usize> {
    let mut best: Option<(f32, Vec<usize>)> = None;
    for rows in 1..=n {
        let counts = row_counts(n, rows);
        let bad = grid_badness(&counts, area);
        if best.as_ref().is_none_or(|(b, _)| bad < *b - 1e-4) {
            best = Some((bad, counts));
        }
    }
    best.map(|(_, c)| c).unwrap_or_default()
}

/// `items` side by side (or stacked, for `Vertical`) with equal shares.
fn chain(axis: Axis, mut items: Vec<Node>) -> Option<Node> {
    let mut acc = items.pop()?;
    // From the back: the last two get 1/2 each, then 1/3 for the new first one, and so on.
    let mut count = 1usize;
    while let Some(first) = items.pop() {
        count += 1;
        acc = Node::Split {
            axis,
            ratio: 1.0 / count as f32,
            first: Box::new(first),
            second: Box::new(acc),
        };
    }
    Some(acc)
}

/// `ids` as an even grid in `area` (reading order: rows top to bottom, left to right).
fn grid(ids: &[BlockId], area: Size) -> Option<Node> {
    let counts = best_rows(ids.len(), area);
    let mut rest = ids.iter().copied();
    let rows = counts
        .iter()
        .filter_map(|&k| {
            let cells: Vec<Node> = rest.by_ref().take(k).map(Node::Leaf).collect();
            chain(Axis::Horizontal, cells)
        })
        .collect();
    chain(Axis::Vertical, rows)
}

/// The main grid plus the strip of small blocks: `axis` is the split between them.
fn with_strip(
    axis: Axis,
    share: f32,
    large: &[BlockId],
    small: &[BlockId],
    main: Size,
) -> Option<Node> {
    let strip_axis = match axis {
        Axis::Horizontal => Axis::Vertical,
        Axis::Vertical => Axis::Horizontal,
    };
    let strip = chain(strip_axis, small.iter().map(|id| Node::Leaf(*id)).collect())?;
    Some(Node::Split {
        axis,
        ratio: 1.0 - share,
        first: Box::new(grid(large, main)?),
        second: Box::new(strip),
    })
}

/// The new layout for `blocks` (reading order, each with its class) in an area of `area`
/// points. A wide area (width >= height) gets the small blocks in a column on the right, a tall
/// one in a row at the bottom. With only small or only large blocks the whole area is one grid.
/// No blocks: an empty layout.
pub fn arrange(blocks: &[(BlockId, BlockClass)], area: Size) -> Layout {
    let pick = |class| -> Vec<BlockId> {
        blocks
            .iter()
            .filter(|(_, c)| *c == class)
            .map(|(id, _)| *id)
            .collect()
    };
    let (small, large) = (pick(BlockClass::Small), pick(BlockClass::Large));
    let root = if small.is_empty() || large.is_empty() {
        let all: Vec<BlockId> = blocks.iter().map(|(id, _)| *id).collect();
        grid(&all, area)
    } else if area.w >= area.h {
        let share = strip_share(area.w, STRIP_MIN_WIDTH);
        let main = Size::new(area.w * (1.0 - share), area.h);
        with_strip(Axis::Horizontal, share, &large, &small, main)
    } else {
        let share = strip_share(area.h, STRIP_MIN_HEIGHT);
        let main = Size::new(area.w, area.h * (1.0 - share));
        with_strip(Axis::Vertical, share, &large, &small, main)
    };
    root.map(Layout::from_root).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    fn ids(n: u64) -> Vec<BlockId> {
        (1..=n).map(BlockId).collect()
    }

    fn all(class: BlockClass, n: u64) -> Vec<(BlockId, BlockClass)> {
        ids(n).into_iter().map(|id| (id, class)).collect()
    }

    fn rects(l: &Layout, w: f32, h: f32) -> Vec<(BlockId, Rect)> {
        l.compute(Rect::new(0.0, 0.0, w, h), 0.0).0
    }

    fn rect_of(r: &[(BlockId, Rect)], id: u64) -> Rect {
        r.iter().find(|(b, _)| *b == BlockId(id)).unwrap().1
    }

    /// Every block of the input appears once and the rectangles tile the area.
    fn check_tiles(l: &Layout, blocks: &[(BlockId, BlockClass)], w: f32, h: f32) {
        let mut got = l.leaves();
        got.sort_by_key(|b| b.0);
        let mut want: Vec<_> = blocks.iter().map(|(b, _)| *b).collect();
        want.sort_by_key(|b| b.0);
        assert_eq!(got, want);
        let total: f32 = rects(l, w, h).iter().map(|(_, r)| r.area()).sum();
        assert!((total - w * h).abs() < 1.0, "{total} vs {}", w * h);
    }

    #[test]
    fn nothing_and_one() {
        assert!(arrange(&[], Size::new(100.0, 100.0)).is_empty());
        let one = arrange(&all(BlockClass::Large, 1), Size::new(100.0, 100.0));
        assert_eq!(one.leaves(), ids(1));
        let small = arrange(&all(BlockClass::Small, 1), Size::new(100.0, 100.0));
        assert_eq!(small.leaves(), ids(1));
    }

    #[test]
    fn grid_of_one_to_nine_tiles_evenly() {
        for n in 1..=9u64 {
            for (w, h) in [(1600.0, 900.0), (900.0, 1600.0), (1000.0, 1000.0)] {
                let b = all(BlockClass::Large, n);
                let l = arrange(&b, Size::new(w, h));
                check_tiles(&l, &b, w, h);
                // Reading order is kept.
                assert_eq!(l.leaves(), ids(n), "n={n} {w}x{h}");
                // Rows with one block more are at most twice as wide per block.
                let r = rects(&l, w, h);
                let min = r.iter().map(|(_, r)| r.area()).fold(f32::MAX, f32::min);
                let max = r.iter().map(|(_, r)| r.area()).fold(0.0, f32::max);
                assert!(max <= min * 2.01, "n={n} {w}x{h}: {min}..{max}");
            }
        }
    }

    #[test]
    fn four_make_two_by_two_and_three_stand_side_by_side_when_wide() {
        let l = arrange(&all(BlockClass::Large, 4), Size::new(1200.0, 900.0));
        let r = rects(&l, 1200.0, 900.0);
        assert_eq!(rect_of(&r, 1).w, 600.0);
        assert_eq!(rect_of(&r, 1).h, 450.0);
        assert_eq!(rect_of(&r, 4).x, 600.0);
        assert_eq!(rect_of(&r, 4).y, 450.0);

        let l = arrange(&all(BlockClass::Large, 3), Size::new(1200.0, 400.0));
        let r = rects(&l, 1200.0, 400.0);
        for id in 1..=3 {
            assert_eq!(rect_of(&r, id).h, 400.0);
            assert!((rect_of(&r, id).w - 400.0).abs() < 0.01);
        }
    }

    #[test]
    fn three_in_a_tall_area_are_stacked() {
        let l = arrange(&all(BlockClass::Large, 3), Size::new(400.0, 1200.0));
        let r = rects(&l, 400.0, 1200.0);
        for id in 1..=3 {
            assert_eq!(rect_of(&r, id).w, 400.0);
        }
    }

    #[test]
    fn odd_counts_use_rows_that_differ_by_one() {
        assert_eq!(row_counts(5, 2), vec![3, 2]);
        assert_eq!(row_counts(7, 3), vec![3, 2, 2]);
    }

    #[test]
    fn wide_area_puts_small_blocks_in_a_right_column() {
        use BlockClass::*;
        let b = [
            (BlockId(1), Large),
            (BlockId(2), Small),
            (BlockId(3), Large),
            (BlockId(4), Small),
            (BlockId(5), Small),
        ];
        let l = arrange(&b, Size::new(1600.0, 900.0));
        check_tiles(&l, &b, 1600.0, 900.0);
        let r = rects(&l, 1600.0, 900.0);
        // The strip is 25 %: 400 wide, the three small blocks stacked, order kept.
        for id in [2, 4, 5] {
            assert_eq!(rect_of(&r, id).x, 1200.0);
            assert_eq!(rect_of(&r, id).w, 400.0);
        }
        assert!(rect_of(&r, 2).y < rect_of(&r, 4).y && rect_of(&r, 4).y < rect_of(&r, 5).y);
        // The large ones share the rest.
        assert!(rect_of(&r, 1).right() <= 1200.0 + 0.01);
        assert!(rect_of(&r, 3).right() <= 1200.0 + 0.01);
    }

    #[test]
    fn tall_area_puts_small_blocks_in_a_bottom_row() {
        use BlockClass::*;
        let b = [
            (BlockId(1), Small),
            (BlockId(2), Large),
            (BlockId(3), Small),
        ];
        let l = arrange(&b, Size::new(800.0, 1200.0));
        check_tiles(&l, &b, 800.0, 1200.0);
        let r = rects(&l, 800.0, 1200.0);
        // 25 % of 1200 = 300 is above the minimum height: a row of 300 at the bottom.
        for id in [1, 3] {
            assert_eq!(rect_of(&r, id).y, 900.0);
            assert_eq!(rect_of(&r, id).h, 300.0);
        }
        assert_eq!(rect_of(&r, 2).h, 900.0);
        assert!(rect_of(&r, 1).x < rect_of(&r, 3).x);
    }

    #[test]
    fn strip_keeps_a_minimum_size_but_not_more_than_the_cap() {
        // 800 wide: 25 % = 200 < 260 -> 260.
        assert!((strip_share(800.0, STRIP_MIN_WIDTH) - 0.325).abs() < 1e-4);
        // Tiny area: capped.
        assert_eq!(strip_share(300.0, STRIP_MIN_WIDTH), STRIP_MAX_SHARE);
        // Big area: the default.
        assert_eq!(strip_share(4000.0, STRIP_MIN_WIDTH), STRIP_DEFAULT_SHARE);
    }

    #[test]
    fn only_small_blocks_fill_the_whole_area() {
        let b = all(BlockClass::Small, 4);
        let l = arrange(&b, Size::new(1200.0, 900.0));
        check_tiles(&l, &b, 1200.0, 900.0);
        let r = rects(&l, 1200.0, 900.0);
        assert_eq!(rect_of(&r, 1).w, 600.0);
    }

    #[test]
    fn square_area_counts_as_wide() {
        use BlockClass::*;
        let b = [(BlockId(1), Large), (BlockId(2), Small)];
        let l = arrange(&b, Size::new(1000.0, 1000.0));
        let r = rects(&l, 1000.0, 1000.0);
        assert_eq!(rect_of(&r, 2).h, 1000.0);
    }
}
