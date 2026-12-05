//! Placement of overlays (picker, dialogs, search bar) over a block: they are anchored at the
//! block but may use the whole window area, so they stay usable in small blocks.

use eframe::egui::{Rect, Vec2, pos2, vec2};

/// Gap kept to the edge of the window area.
pub const MARGIN: f32 = 6.0;

/// Horizontal alignment of an overlay relative to its block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HAlign {
    Center,
    Right,
}

/// Where an overlay goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub rect: Rect,
    /// The wanted height did not fit: the content has to scroll or shrink.
    pub clipped: bool,
}

fn clamp_into(v: f32, lo: f32, hi: f32) -> f32 {
    // Window smaller than the overlay: keep the start visible.
    if hi < lo { lo } else { v.clamp(lo, hi) }
}

/// Rectangle for an overlay of the size `want`, aligned to `anchor` (the block body, `top`
/// below its upper edge), moved into `area` and reduced to it if needed.
pub fn place(anchor: Rect, area: Rect, want: Vec2, align: HAlign, top: f32) -> Placement {
    let w = want.x.min(area.width() - 2.0 * MARGIN).max(1.0);
    let h = want.y.min(area.height() - 2.0 * MARGIN).max(1.0);
    let x = match align {
        HAlign::Center => anchor.center().x - w / 2.0,
        HAlign::Right => anchor.max.x - w - MARGIN,
    };
    let x = clamp_into(x, area.min.x + MARGIN, area.max.x - MARGIN - w);
    let y = clamp_into(
        anchor.min.y + top,
        area.min.y + MARGIN,
        area.max.y - MARGIN - h,
    );
    Placement {
        rect: Rect::from_min_size(pos2(x, y), vec2(w, h)),
        clipped: want.y > h,
    }
}

/// First row to show in a list of rows with the heights `heights` so that at most `avail`
/// height is used. `first`: the current first row (kept, but never so far down that space
/// at the end stays empty). `moved`: the selection changed, so `selected` is made visible;
/// otherwise the user scrolled freely.
pub fn first_row(heights: &[f32], first: usize, selected: usize, avail: f32, moved: bool) -> usize {
    if heights.is_empty() {
        return 0;
    }
    // Smallest first row for which everything below still fits.
    let mut max_first = heights.len();
    let mut sum = 0.0;
    while max_first > 0 && sum + heights[max_first - 1] <= avail {
        max_first -= 1;
        sum += heights[max_first];
    }
    let max_first = max_first.min(heights.len() - 1);
    let mut first = first.min(max_first);
    if moved {
        let sel = selected.min(heights.len() - 1);
        if sel < first {
            first = sel;
        }
        while first < sel && heights[first..=sel].iter().sum::<f32>() > avail {
            first += 1;
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }

    #[test]
    fn fits_inside_big_block_at_its_top() {
        let area = r(0.0, 30.0, 1000.0, 700.0);
        let block = r(100.0, 100.0, 700.0, 500.0);
        let p = place(block, area, vec2(400.0, 200.0), HAlign::Center, 8.0);
        assert!(!p.clipped);
        assert_eq!(p.rect, r(200.0, 108.0, 600.0, 308.0));
    }

    #[test]
    fn small_block_uses_window_space() {
        let area = r(0.0, 30.0, 1000.0, 700.0);
        let block = r(100.0, 600.0, 300.0, 690.0);
        let p = place(block, area, vec2(420.0, 300.0), HAlign::Center, 8.0);
        assert!(!p.clipped);
        assert!(p.rect.max.y <= area.max.y - MARGIN);
        assert_eq!(p.rect.height(), 300.0);
        assert!(area.contains_rect(p.rect));
        // Still horizontally near the block.
        assert!(p.rect.min.x < 300.0 && p.rect.max.x > 100.0);
    }

    #[test]
    fn too_tall_is_reduced_and_marked() {
        let area = r(0.0, 30.0, 500.0, 230.0);
        let block = r(0.0, 30.0, 500.0, 230.0);
        let p = place(block, area, vec2(420.0, 900.0), HAlign::Center, 8.0);
        assert!(p.clipped);
        assert_eq!(p.rect.min.y, 36.0);
        assert_eq!(p.rect.max.y, 224.0);
    }

    #[test]
    fn narrow_window_and_edges() {
        let area = r(0.0, 0.0, 200.0, 300.0);
        let p = place(
            r(150.0, 0.0, 200.0, 100.0),
            area,
            vec2(420.0, 28.0),
            HAlign::Right,
            6.0,
        );
        assert_eq!(p.rect.min.x, MARGIN);
        assert_eq!(p.rect.max.x, 200.0 - MARGIN);
        // Right aligned bar of a block inside the window.
        let p = place(
            r(0.0, 0.0, 600.0, 100.0),
            r(0.0, 0.0, 800.0, 300.0),
            vec2(200.0, 28.0),
            HAlign::Right,
            6.0,
        );
        assert_eq!(p.rect.max.x, 594.0);
        // Block at the left edge: a centered overlay does not leave the window.
        let p = place(
            r(0.0, 0.0, 40.0, 100.0),
            r(0.0, 0.0, 800.0, 300.0),
            vec2(300.0, 100.0),
            HAlign::Center,
            8.0,
        );
        assert_eq!(p.rect.min.x, MARGIN);
    }

    #[test]
    fn selected_row_stays_visible() {
        let h = vec![20.0, 24.0, 24.0, 20.0, 24.0, 24.0, 24.0];
        // 3 rows of 24 fit.
        assert_eq!(first_row(&h, 0, 0, 72.0, true), 0);
        assert_eq!(first_row(&h, 0, 2, 72.0, true), 0);
        // Moving down: the list follows.
        let f = first_row(&h, 0, 6, 72.0, true);
        assert!(h[f..=6].iter().sum::<f32>() <= 72.0);
        assert!(f > 0);
        // Moving up again.
        assert_eq!(first_row(&h, f, 1, 72.0, true), 1);
        // Free scrolling is kept, but not beyond the end.
        assert_eq!(first_row(&h, 2, 0, 72.0, false), 2);
        let end = first_row(&h, 99, 0, 72.0, false);
        assert!(h[end..].iter().sum::<f32>() <= 72.0);
        assert!(end > 0);
        // Everything fits: start at the top.
        assert_eq!(first_row(&h, 3, 5, 500.0, true), 0);
        assert_eq!(first_row(&[], 3, 0, 10.0, true), 0);
    }

    #[test]
    fn selection_larger_than_view_is_still_first() {
        assert_eq!(first_row(&[24.0, 24.0], 0, 1, 10.0, true), 1);
    }
}
