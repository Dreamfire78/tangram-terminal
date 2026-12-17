//! Room for the input rows of the filter bar: a pure calculation (widths in, rows and
//! positions out). The fields Show and Hide go side by side, then the search field with
//! the find arrows and the context stepper; where a row would be too narrow, its items wrap
//! into further rows, so that nothing overlaps and no field gets less than a usable width.

/// What a row holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Item {
    Show,
    Hide,
    Search,
    /// The previous / next hit buttons (and the "not found" note behind them).
    Arrows,
    /// The context stepper (label, minus, number, plus), at the right edge of its row.
    Context,
}

/// Where an item stands: left edge (relative to the start of the rows) and width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placed {
    pub item: Item,
    pub x: f32,
    pub w: f32,
}

/// Measures in pixels (already scaled).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Sizes {
    /// Width of the labels of Show, Hide and Search including their gap to the field.
    pub labels: [f32; 3],
    /// The case and regex toggles right of a field.
    pub toggles: f32,
    /// The least width of the input part of a field.
    pub min_field: f32,
    pub arrows: f32,
    pub context: f32,
    /// Gap between the items of a row.
    pub gap: f32,
}

impl Sizes {
    fn min_of(&self, item: Item) -> f32 {
        let field = |l: f32| l + self.min_field + self.toggles;
        match item {
            Item::Show => field(self.labels[0]),
            Item::Hide => field(self.labels[1]),
            Item::Search => field(self.labels[2]),
            Item::Arrows => self.arrows,
            Item::Context => self.context,
        }
    }

    fn is_field(item: Item) -> bool {
        matches!(item, Item::Show | Item::Hide | Item::Search)
    }
}

/// Splits `items` into rows that fit `avail` at their least widths (each row has at least one
/// item).
fn wrap(items: &[Item], s: &Sizes, avail: f32) -> Vec<Vec<Item>> {
    let mut rows: Vec<Vec<Item>> = Vec::new();
    let mut used = 0.0;
    for &it in items {
        let w = s.min_of(it);
        match rows.last_mut() {
            Some(row) if used + s.gap + w <= avail => {
                row.push(it);
                used += s.gap + w;
            }
            _ => {
                rows.push(vec![it]);
                used = w;
            }
        }
    }
    rows
}

/// Places the items of one row. Fields share what the fixed items leave (at most `cap` each);
/// the context stepper stands at the right edge.
fn place_row(row: &[Item], s: &Sizes, avail: f32, cap: f32) -> Vec<Placed> {
    let gaps = s.gap * row.len().saturating_sub(1) as f32;
    let fixed: f32 = row
        .iter()
        .filter(|i| !Sizes::is_field(**i))
        .map(|i| s.min_of(*i))
        .sum();
    let fields = row.iter().filter(|i| Sizes::is_field(**i)).count();
    let mins: f32 = row
        .iter()
        .filter(|i| Sizes::is_field(**i))
        .map(|i| s.min_of(*i))
        .sum();
    // What the fields get above their least widths, per field.
    let extra = if fields == 0 {
        0.0
    } else {
        ((avail - fixed - gaps - mins) / fields as f32).max(0.0)
    };
    // Equal widths where every field has its least width at that, else the least widths plus
    // equal parts of the rest.
    let equal = if fields == 0 {
        0.0
    } else {
        (avail - fixed - gaps) / fields as f32
    };
    let all_fit = row
        .iter()
        .filter(|i| Sizes::is_field(**i))
        .all(|i| s.min_of(*i) <= equal);
    let mut x = 0.0;
    let mut out = Vec::with_capacity(row.len());
    for &item in row {
        let min = s.min_of(item);
        let w = if Sizes::is_field(item) {
            if all_fit { equal } else { min + extra }.min(cap).max(min)
        } else {
            min
        }
        .min(avail);
        let at = if item == Item::Context {
            (avail - w).max(x)
        } else {
            x
        };
        out.push(Placed { item, x: at, w });
        x = at + w + s.gap;
    }
    out
}

/// The rows below the level line for `avail` width: Show and Hide, then Search with the arrows and
/// the context stepper. With enough room that is two rows with Show and Hide each half and the search
/// field as wide as Show; otherwise the items wrap, fields then use the full width of their row.
pub(crate) fn plan(avail: f32, s: &Sizes) -> Vec<Vec<Placed>> {
    let top = wrap(&[Item::Show, Item::Hide], s, avail);
    let bottom = wrap(&[Item::Search, Item::Arrows, Item::Context], s, avail);
    let roomy = top.len() == 1;
    let half = (avail - s.gap) / 2.0;
    let mut rows = Vec::new();
    for row in top {
        let cap = if roomy { half } else { f32::MAX };
        rows.push(place_row(&row, s, avail, cap));
    }
    for row in bottom {
        let cap = if roomy { half } else { f32::MAX };
        rows.push(place_row(&row, s, avail, cap));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(label: f32) -> Sizes {
        Sizes {
            labels: [label, label + 20.0, label],
            toggles: 50.0,
            min_field: 80.0,
            arrows: 44.0,
            context: 110.0,
            gap: 10.0,
        }
    }

    fn check(avail: f32, s: &Sizes) -> Vec<Vec<Placed>> {
        let rows = plan(avail, s);
        let mut seen = Vec::new();
        for row in &rows {
            let mut right = 0.0f32;
            for p in row {
                assert!(p.x >= right - 0.01, "overlap at {avail}: {row:?}");
                assert!(p.x + p.w <= avail + 0.01, "outside at {avail}: {row:?}");
                right = p.x + p.w;
                if Sizes::is_field(p.item) {
                    assert!(
                        p.w >= s.min_of(p.item) - 0.01 || p.w >= avail - 0.01,
                        "field too narrow at {avail}: {p:?}"
                    );
                }
                seen.push(p.item);
            }
        }
        // Every item stands exactly once.
        assert_eq!(
            seen,
            [
                Item::Show,
                Item::Hide,
                Item::Search,
                Item::Arrows,
                Item::Context
            ]
        );
        rows
    }

    #[test]
    fn wide_bar_keeps_two_rows() {
        let s = sizes(50.0);
        for avail in [624.0, 434.0] {
            let rows = check(avail, &s);
            assert_eq!(rows.len(), 2, "{avail}");
            // Show and Hide each take half.
            let half = (avail - 10.0) / 2.0;
            assert!((rows[0][0].w - half).abs() < 0.01);
            assert!((rows[0][1].w - half).abs() < 0.01);
            assert!((rows[1][0].w - half).abs() < 0.01);
            assert_eq!(rows[1][2].item, Item::Context);
            assert!((rows[1][2].x + rows[1][2].w - avail).abs() < 0.01);
        }
    }

    #[test]
    fn narrow_bar_wraps_without_overlap() {
        let s = sizes(50.0);
        for avail in (150..=420).step_by(5) {
            check(avail as f32, &s);
        }
        let rows = check(304.0, &s);
        // Show, Hide, Search + arrows, Context.
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].len(), 1);
        assert!((rows[0][0].w - 304.0).abs() < 0.01);
    }

    #[test]
    fn long_labels_still_fit() {
        // A long label (other language, larger zoom).
        let s = sizes(90.0);
        for avail in (150..=700).step_by(7) {
            check(avail as f32, &s);
        }
    }

    #[test]
    fn tiny_width_never_exceeds_the_row() {
        let s = sizes(50.0);
        let rows = check(100.0, &s);
        assert!(rows.iter().all(|r| r.len() == 1));
    }

    #[test]
    fn more_room_never_means_more_rows() {
        let s = sizes(60.0);
        let mut last = usize::MAX;
        for avail in (100..=900).step_by(4) {
            let n = plan(avail as f32, &s).len();
            assert!(n <= last, "{avail}");
            last = n;
        }
    }
}
