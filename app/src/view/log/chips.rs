//! Room for the level buttons of the filter bar: a pure calculation (widths in, form and
//! positions out) for any number of levels.

/// How the level buttons are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    /// Colour dot, name and count.
    Full,
    /// Colour dot and count only (the name is in the tooltip).
    Compact,
}

/// The result: one form for all buttons, where the visible ones start and how wide they are.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChipLayout {
    pub form: Form,
    /// Left edge and width of each visible button, from the start (offsets, not screen
    /// positions).
    pub chips: Vec<(f32, f32)>,
    /// The "+N" button for the levels that do not fit: left edge and width. It stands behind the last visible
    /// button; `None` if everything fits (or if not even this button does).
    pub more: Option<(f32, f32)>,
    /// Right edge of the last button, "+N" included (0 if none).
    pub end: f32,
}

impl ChipLayout {
    /// Number of buttons that are drawn; the rest does not fit.
    pub fn visible(&self) -> usize {
        self.chips.len()
    }
}

fn total(widths: &[f32], gap: f32) -> f32 {
    widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32
}

fn place(form: Form, widths: &[f32], gap: f32) -> ChipLayout {
    let mut x = 0.0;
    let chips: Vec<(f32, f32)> = widths
        .iter()
        .map(|w| {
            let c = (x, *w);
            x += w + gap;
            c
        })
        .collect();
    let end = chips.last().map_or(0.0, |(x, w)| x + w);
    ChipLayout {
        form,
        chips,
        more: None,
        end,
    }
}

/// Chooses the form for `avail` width: full if all buttons fit, else compact if all fit, else
/// compact with as many buttons as fit (the buttons further right are left out) and a "+N" button of the width
/// `more_w` behind them (it stands where the first left out button would). `full` and `compact` hold the width of
/// each button in the two forms, in the order of the levels.
pub(crate) fn layout(
    full: &[f32],
    compact: &[f32],
    gap: f32,
    more_w: f32,
    avail: f32,
) -> ChipLayout {
    debug_assert_eq!(full.len(), compact.len());
    if total(full, gap) <= avail {
        return place(Form::Full, full, gap);
    }
    if total(compact, gap) <= avail {
        return place(Form::Compact, compact, gap);
    }
    // As many as fit together with the "+N" button.
    let mut n = 0;
    while n < compact.len() && total(&compact[..=n], gap) + gap + more_w <= avail {
        n += 1;
    }
    let mut l = place(Form::Compact, &compact[..n], gap);
    let at = if n == 0 { 0.0 } else { l.end + gap };
    if at + more_w <= avail {
        l.more = Some((at, more_w));
        l.end = at + more_w;
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    const MORE: f32 = 24.0;

    #[test]
    fn everything_fits_in_the_full_form() {
        let l = layout(&[50.0, 60.0, 70.0], &[20.0; 3], 4.0, MORE, 200.0);
        assert_eq!(l.form, Form::Full);
        assert_eq!(l.chips, vec![(0.0, 50.0), (54.0, 60.0), (118.0, 70.0)]);
        assert_eq!(l.more, None);
        assert_eq!(l.end, 188.0);
    }

    #[test]
    fn all_buttons_change_form_together() {
        let l = layout(&[50.0, 60.0, 70.0], &[20.0, 22.0, 24.0], 4.0, MORE, 100.0);
        assert_eq!(l.form, Form::Compact);
        assert_eq!(l.visible(), 3);
        assert_eq!(l.more, None);
        assert_eq!(l.end, 20.0 + 4.0 + 22.0 + 4.0 + 24.0);
    }

    #[test]
    fn too_narrow_even_for_compact_leaves_out_the_right_buttons_behind_a_more_button() {
        let l = layout(&[50.0; 5], &[20.0; 5], 4.0, MORE, 80.0);
        assert_eq!(l.form, Form::Compact);
        // 2 x 20 + 3 x 4 + 24 = 76 <= 80, three would be 100: two buttons and "+N" fit.
        assert_eq!(l.visible(), 2);
        assert_eq!(l.more, Some((48.0, MORE)));
        assert_eq!(l.end, 72.0);
    }

    #[test]
    fn only_the_more_button_when_no_button_fits_with_it() {
        let l = layout(&[50.0; 5], &[20.0; 5], 4.0, MORE, 30.0);
        assert_eq!(l.visible(), 0);
        assert_eq!(l.more, Some((0.0, MORE)));
        // not even that
        let l = layout(&[50.0; 5], &[20.0; 5], 4.0, MORE, 10.0);
        assert_eq!(l.visible(), 0);
        assert_eq!(l.more, None);
    }

    #[test]
    fn never_wider_than_the_room_for_any_count() {
        for n in 0..17 {
            for avail in [0.0, 10.0, 25.0, 60.0, 130.0, 400.0] {
                let full = vec![50.0; n];
                let compact = vec![20.0; n];
                let l = layout(&full, &compact, 4.0, MORE, avail);
                assert!(l.end <= avail.max(0.0), "n={n} avail={avail} end={}", l.end);
                assert!(l.visible() <= n);
                // "+N" only when something is left out
                assert!(!(l.more.is_some() && l.visible() == n));
            }
        }
    }

    #[test]
    fn no_levels_no_buttons() {
        let l = layout(&[], &[], 4.0, MORE, 100.0);
        assert_eq!(l.visible(), 0);
        assert_eq!(l.more, None);
        assert_eq!(l.end, 0.0);
    }
}
