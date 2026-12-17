//! Layers of a text row with search matches and a selection (pure helpers, so the order can be
//! tested). Painting order per row: match fills, selection (not over the current match, which is
//! the selection itself), then the text: syntax colours outside the matches, a fixed colour inside.

use std::ops::Range;

/// How a search match is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkKind {
    /// Any match but the one the cursor stands on.
    Other,
    /// The match that is selected exactly (the one jumped to with the find bar).
    Current,
}

/// Kind of match `m` given the selection `sel` (both in document chars).
pub(crate) fn kind(m: &Range<usize>, sel: &Range<usize>) -> MarkKind {
    if !sel.is_empty() && m == sel {
        MarkKind::Current
    } else {
        MarkKind::Other
    }
}

/// The part of match `m` that lies in the visual row `row` (a wrapped match is cut at the row
/// ends); `None` if nothing of it is in the row. All in chars of the same base.
pub(crate) fn in_row(m: &Range<usize>, row: &Range<usize>) -> Option<Range<usize>> {
    let a = m.start.max(row.start);
    let b = m.end.min(row.end);
    (a < b).then_some(a..b)
}

/// Whether the plain selection fill is skipped on a row: the current match stands for it.
pub(crate) fn skip_selection(kinds: impl IntoIterator<Item = MarkKind>) -> bool {
    kinds.into_iter().any(|k| k == MarkKind::Current)
}

/// The stretches of `x0..x1` outside the sorted, non-overlapping `holes` (x ranges): the parts
/// that keep the syntax colours.
pub(crate) fn gaps(x0: f32, x1: f32, holes: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let mut x = x0;
    for &(a, b) in holes {
        if a > x {
            out.push((x, a.min(x1)));
        }
        x = x.max(b);
    }
    if x < x1 {
        out.push((x, x1));
    }
    out.retain(|(a, b)| b > a);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_match_is_not_current() {
        assert_eq!(kind(&(5..9), &(0..0)), MarkKind::Other);
        assert_eq!(kind(&(5..9), &(0..3)), MarkKind::Other);
    }

    #[test]
    fn match_equal_to_selection_is_current() {
        assert_eq!(kind(&(5..9), &(5..9)), MarkKind::Current);
        assert!(skip_selection([MarkKind::Other, MarkKind::Current]));
        assert!(!skip_selection([MarkKind::Other]));
    }

    #[test]
    fn selection_partly_over_a_match_keeps_both() {
        // Selection 7..12 over match 5..9: the match is no current one, so the selection is
        // painted over its fill and the match text stays fixed (readable).
        let m = 5..9;
        assert_eq!(kind(&m, &(7..12)), MarkKind::Other);
        assert!(!skip_selection([kind(&m, &(7..12))]));
        // Syntax colours remain only outside the match.
        assert_eq!(
            gaps(0.0, 100.0, &[(50.0, 90.0)]),
            vec![(0.0, 50.0), (90.0, 100.0)]
        );
    }

    #[test]
    fn wrapped_match_is_cut_at_row_ends() {
        let m = 8..14;
        assert_eq!(in_row(&m, &(0..10)), Some(8..10));
        assert_eq!(in_row(&m, &(10..20)), Some(10..14));
        assert_eq!(in_row(&m, &(14..20)), None);
        assert_eq!(in_row(&m, &(0..8)), None);
    }

    #[test]
    fn gaps_edge_cases() {
        assert_eq!(gaps(0.0, 10.0, &[]), vec![(0.0, 10.0)]);
        assert_eq!(gaps(0.0, 10.0, &[(0.0, 10.0)]), Vec::<(f32, f32)>::new());
        assert_eq!(
            gaps(0.0, 10.0, &[(0.0, 3.0), (5.0, 7.0)]),
            vec![(3.0, 5.0), (7.0, 10.0)]
        );
    }
}
