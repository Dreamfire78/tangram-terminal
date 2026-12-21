//! The buttons of the connections block: wrapping rows of buttons and folding the last ones into the
//! "more" menu (a button itself is [`crate::view::ui::button`]).

use super::*;

/// Gap between two buttons of a row and between two rows of buttons.
pub(super) const BTN_GAP: f32 = 8.0;
pub(super) const BTN_ROW_GAP: f32 = 6.0;

/// Wraps buttons of the given widths into rows of at most `max_w`: the x offset and row of each
/// button, and the number of rows (at least 1). A button wider than the row has a row of its own.
pub(super) fn wrap_slots(widths: &[f32], max_w: f32, gap: f32) -> (Vec<(f32, usize)>, usize) {
    let mut out = Vec::with_capacity(widths.len());
    let (mut x, mut row) = (0.0_f32, 0_usize);
    for &w in widths {
        if x > 0.0 && x + w > max_w {
            x = 0.0;
            row += 1;
        }
        out.push((x, row));
        x += w + gap;
    }
    (out, row + 1)
}

/// Width of the "⋯" button (points before scaling).
pub(super) const MORE_W: f32 = 34.0;

/// Where the buttons of a section sit.
pub(super) struct BtnLayout {
    /// The x offset and row of each button shown; the last one is "⋯" when `inline` is less than the number of buttons.
    pub(super) slots: Vec<(f32, usize)>,
    /// The width of each of them.
    pub(super) widths: Vec<f32>,
    pub(super) rows: usize,
    /// How many buttons are in the row; the rest are in the "⋯" menu.
    pub(super) inline: usize,
}

/// The number of buttons of `widths` (in order) that fit into one row of `max_w` together with a "⋯" button of
/// `more_w`; all of them if they fit without it. The first one always stays.
pub(super) fn fit_inline(widths: &[f32], max_w: f32, gap: f32, more_w: f32) -> usize {
    let n = widths.len();
    let all: f32 = widths.iter().map(|w| w + gap).sum::<f32>() - gap;
    if all <= max_w {
        return n;
    }
    let (mut used, mut k) = (0.0_f32, 0);
    for w in widths {
        if used + w + gap + more_w > max_w {
            break;
        }
        used += w + gap;
        k += 1;
    }
    k.max(1)
}

/// The layout of the buttons: "Verwalten" has one row whose last buttons fold into "⋯" where the row is too
/// narrow; the buttons of the other sections wrap into rows.
pub(super) fn button_layout(section: Section, widths: &[f32], max_w: f32, gap: f32) -> BtnLayout {
    if section != Section::Manage {
        let (slots, rows) = wrap_slots(widths, max_w, gap);
        return BtnLayout {
            slots,
            widths: widths.to_vec(),
            rows,
            inline: widths.len(),
        };
    }
    let more_w = sc(MORE_W);
    let inline = fit_inline(widths, max_w, gap, more_w);
    let mut shown: Vec<f32> = widths[..inline].to_vec();
    if inline < widths.len() {
        shown.push(more_w);
    }
    let mut x = 0.0;
    let slots = shown
        .iter()
        .map(|w| {
            let at = x;
            x += w + gap;
            (at, 0)
        })
        .collect();
    BtnLayout {
        slots,
        widths: shown,
        rows: 1,
        inline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_buttons_fold_into_the_more_menu() {
        let w = [80.0, 80.0, 80.0, 80.0, 80.0];
        // Room for all: no menu.
        assert_eq!(fit_inline(&w, 450.0, 8.0, 34.0), 5);
        // Too narrow: the buttons that fit together with the menu button stay, the rest go from the end.
        assert_eq!(fit_inline(&w, 400.0, 8.0, 34.0), 4);
        assert_eq!(fit_inline(&w, 300.0, 8.0, 34.0), 3);
        assert_eq!(fit_inline(&w, 200.0, 8.0, 34.0), 1);
        // The first (main) button stays however narrow it gets.
        assert_eq!(fit_inline(&w, 50.0, 8.0, 34.0), 1);
        assert_eq!(fit_inline(&[], 50.0, 8.0, 34.0), 0);
    }

    #[test]
    fn buttons_wrap_into_rows() {
        let (slots, rows) = wrap_slots(&[100.0, 100.0, 100.0], 500.0, 8.0);
        assert_eq!(rows, 1);
        assert_eq!(slots, vec![(0.0, 0), (108.0, 0), (216.0, 0)]);
        let (slots, rows) = wrap_slots(&[100.0, 100.0, 100.0], 250.0, 8.0);
        assert_eq!(rows, 2);
        assert_eq!(slots, vec![(0.0, 0), (108.0, 0), (0.0, 1)]);
        // A button wider than the row: a row of its own, never an empty row first.
        let (slots, rows) = wrap_slots(&[300.0, 50.0], 200.0, 8.0);
        assert_eq!(rows, 2);
        assert_eq!(slots, vec![(0.0, 0), (0.0, 1)]);
        assert_eq!(wrap_slots(&[], 200.0, 8.0), (vec![], 1));
    }
}
