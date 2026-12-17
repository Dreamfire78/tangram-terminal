//! What a block header gives up when its block is narrow: the title and where the block works
//! stay visible longest.
//!
//! The header keeps, in this order of importance: the close button, the location chip
//! (local / SSH / WSL; at the end only as a coloured symbol), the title, the other chips (by
//! [`ChipRank`]), and last of all the split / undock / magnify buttons, which fold into one
//! "⋯" button first. [`steps`] is that ranking as a list; [`plan`] takes the steps one by one
//! until everything left fits.

/// Rank of a chip: the lower, the earlier the chip is hidden (into the chip "+N"). Chips of the
/// same rank go from left to right. The location chip is never hidden by the chip steps: it
/// shrinks to a symbol ([`Step::LocationSymbol`]) and goes last ([`Step::HideLocation`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ChipRank {
    /// The zoom of the block (only when not 100 %): extra information, the first to go into "+N".
    Zoom,
    /// A chip of the view ("geändert", ...).
    Extra,
    /// The user a remote block works as.
    User,
    /// "dauerhaft".
    Durable,
    /// The state ("verbunden", "beendet", ...).
    Status,
    /// Multiexec ("Multi"): which terminals get the typed keys.
    Multi,
    /// The shell runs as administrator.
    Admin,
    /// Where the block works: Lokal, SSH, WSL.
    Location,
}

/// One chip of the header as the planner sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChipIn {
    pub w: f32,
    /// Width of a shorter text of the chip ("Multi" for "Multi · wartet"), if it has one.
    pub short_w: Option<f32>,
    pub rank: ChipRank,
}

/// How a chip is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChipShow {
    Full,
    Short,
    /// Only a coloured symbol (the location chip).
    Symbol,
    /// In the list of the chip "+N".
    Hidden,
}

/// How much room the title asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitleShow {
    /// Its full width, up to [`HeaderIn::title_keep`].
    Keep,
    /// Shortened down to [`HeaderIn::title_min`] (with "…").
    Short,
    /// No title at all.
    Hidden,
}

/// One step of giving up room, in the order the header takes them ([`steps`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Split right / down, undock and magnify go into the "⋯" button.
    FoldButtons,
    /// Chips with a shorter text use it.
    ShortenChips,
    /// Chip `i` goes into the chip "+N".
    HideChip(usize),
    /// The title is shortened with "…".
    ShortenTitle,
    /// The location chip becomes a coloured symbol.
    LocationSymbol,
    /// The leftmost of the remaining other buttons (restart, connection, edit) goes away.
    DropButton,
    HideTitle,
    /// The location goes into the chip "+N", too.
    HideLocation,
}

/// What the header has to place between the title start and the close button.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeaderIn<'a> {
    /// Room from the left end of the title to the right end of the buttons left of "×".
    pub avail: f32,
    /// Width of one icon button (its hit area).
    pub btn_w: f32,
    /// Buttons that stay until late (restart, connection, edit), right to left.
    pub fixed: usize,
    /// Buttons that fold into "⋯" first (split right, split down, undock, magnify).
    pub foldable: usize,
    /// The chips, left to right.
    pub chips: &'a [ChipIn],
    /// Width of the location chip as a symbol.
    pub symbol_w: f32,
    pub gap: f32,
    /// Full width of the title.
    pub title_w: f32,
    /// The title keeps up to this width before chips are hidden.
    pub title_keep: f32,
    /// The title is not shortened below this width (then it goes away).
    pub title_min: f32,
}

/// The result: what is shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plan {
    /// The foldable buttons are in the "⋯" button.
    pub folded: bool,
    /// How many of the fixed buttons are shown (the first ones, right to left).
    pub fixed: usize,
    pub chips: Vec<ChipShow>,
    pub title: TitleShow,
}

impl Plan {
    /// Number of chips in the chip "+N".
    pub(crate) fn hidden(&self) -> usize {
        self.chips
            .iter()
            .filter(|c| **c == ChipShow::Hidden)
            .count()
    }
}

/// The order in which the header gives up room. Fixed buttons are dropped one by one
/// (`fixed` times [`Step::DropButton`]).
pub(crate) fn steps(chips: &[ChipIn], foldable: usize, fixed: usize) -> Vec<Step> {
    let mut out = Vec::new();
    // Folding one button into "⋯" gains nothing.
    if foldable >= 2 {
        out.push(Step::FoldButtons);
    }
    if chips.iter().any(|c| c.short_w.is_some()) {
        out.push(Step::ShortenChips);
    }
    let mut order: Vec<usize> = (0..chips.len())
        .filter(|&i| chips[i].rank != ChipRank::Location)
        .collect();
    // Stable: same rank from left to right.
    order.sort_by_key(|&i| chips[i].rank);
    out.extend(order.into_iter().map(Step::HideChip));
    out.push(Step::ShortenTitle);
    let location = chips.iter().any(|c| c.rank == ChipRank::Location);
    if location {
        out.push(Step::LocationSymbol);
    }
    out.extend(std::iter::repeat_n(Step::DropButton, fixed));
    out.push(Step::HideTitle);
    if location {
        out.push(Step::HideLocation);
    }
    out
}

/// Width the header needs for `plan`; `more_w(n)` is the width of the chip "+n".
pub(crate) fn needed(h: &HeaderIn, plan: &Plan, more_w: &dyn Fn(usize) -> f32) -> f32 {
    let buttons = if plan.folded {
        usize::from(h.foldable > 0)
    } else {
        h.foldable
    } + plan.fixed;
    let mut w = h.btn_w * buttons as f32;
    for (c, show) in h.chips.iter().zip(&plan.chips) {
        w += match show {
            ChipShow::Full => c.w + h.gap,
            ChipShow::Short => c.short_w.unwrap_or(c.w) + h.gap,
            ChipShow::Symbol => h.symbol_w + h.gap,
            ChipShow::Hidden => 0.0,
        };
    }
    let hidden = plan.hidden();
    if hidden > 0 {
        w += more_w(hidden) + h.gap;
    }
    w + match plan.title {
        TitleShow::Keep => h.title_w.min(h.title_keep),
        TitleShow::Short => h.title_w.min(h.title_min),
        TitleShow::Hidden => 0.0,
    }
}

/// Applies `step` to `plan`.
fn apply(plan: &mut Plan, step: Step, chips: &[ChipIn]) {
    match step {
        Step::FoldButtons => plan.folded = true,
        Step::ShortenChips => {
            for (show, c) in plan.chips.iter_mut().zip(chips) {
                if c.short_w.is_some() && *show == ChipShow::Full {
                    *show = ChipShow::Short;
                }
            }
        }
        Step::HideChip(i) => {
            if let Some(s) = plan.chips.get_mut(i) {
                *s = ChipShow::Hidden;
            }
        }
        Step::ShortenTitle => plan.title = TitleShow::Short,
        Step::LocationSymbol | Step::HideLocation => {
            let to = if step == Step::LocationSymbol {
                ChipShow::Symbol
            } else {
                ChipShow::Hidden
            };
            for (show, c) in plan.chips.iter_mut().zip(chips) {
                if c.rank == ChipRank::Location {
                    *show = to;
                }
            }
        }
        Step::DropButton => plan.fixed = plan.fixed.saturating_sub(1),
        Step::HideTitle => plan.title = TitleShow::Hidden,
    }
}

/// What the header shows: everything, or after as many [`steps`] as needed to fit into
/// `h.avail` (all of them if even that does not fit; the header clips the rest).
pub(crate) fn plan(h: &HeaderIn, more_w: &dyn Fn(usize) -> f32) -> Plan {
    let mut p = Plan {
        folded: false,
        fixed: h.fixed,
        chips: vec![ChipShow::Full; h.chips.len()],
        title: TitleShow::Keep,
    };
    for step in steps(h.chips, h.foldable, h.fixed) {
        if needed(h, &p, more_w) <= h.avail {
            break;
        }
        apply(&mut p, step, h.chips);
    }
    p
}

/// `text` cut so that `measure` of the result is at most `max_w`, with "…" at the end
/// (unchanged if it fits; only "…" if not even one character fits).
pub(crate) fn elide(text: &str, max_w: f32, measure: &dyn Fn(&str) -> f32) -> String {
    if measure(text) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        if measure(&cand) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>().trim_end().to_owned() + "…"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(w: f32, rank: ChipRank) -> ChipIn {
        ChipIn {
            w,
            short_w: None,
            rank,
        }
    }

    fn more(n: usize) -> f32 {
        20.0 + n as f32
    }

    /// A terminal over SSH: location, state, user.
    fn ssh_chips() -> Vec<ChipIn> {
        vec![
            chip(30.0, ChipRank::Location),
            chip(40.0, ChipRank::User),
            chip(60.0, ChipRank::Status),
        ]
    }

    fn input(avail: f32, chips: &[ChipIn]) -> HeaderIn<'_> {
        HeaderIn {
            avail,
            btn_w: 24.0,
            fixed: 1,
            foldable: 4,
            chips,
            symbol_w: 20.0,
            gap: 4.0,
            title_w: 100.0,
            title_keep: 120.0,
            title_min: 40.0,
        }
    }

    #[test]
    fn the_ranking_folds_buttons_first_then_chips_then_title_and_location_last() {
        let chips = ssh_chips();
        assert_eq!(
            steps(&chips, 4, 2),
            vec![
                Step::FoldButtons,
                Step::HideChip(1), // user
                Step::HideChip(2), // state
                Step::ShortenTitle,
                Step::LocationSymbol,
                Step::DropButton,
                Step::DropButton,
                Step::HideTitle,
                Step::HideLocation,
            ]
        );
    }

    #[test]
    fn chips_of_the_same_rank_go_from_left_to_right_and_admin_outlasts_the_state() {
        let chips = vec![
            chip(30.0, ChipRank::Location),
            chip(30.0, ChipRank::Admin),
            chip(30.0, ChipRank::Extra),
            chip(30.0, ChipRank::Extra),
            chip(30.0, ChipRank::Status),
            chip(30.0, ChipRank::Multi),
        ];
        let hide: Vec<Step> = steps(&chips, 4, 0)
            .into_iter()
            .filter(|s| matches!(s, Step::HideChip(_)))
            .collect();
        assert_eq!(
            hide,
            vec![
                Step::HideChip(2),
                Step::HideChip(3),
                Step::HideChip(4),
                Step::HideChip(5),
                Step::HideChip(1),
            ]
        );
    }

    #[test]
    fn the_zoom_chip_is_the_first_to_go_into_the_list() {
        let chips = vec![
            chip(30.0, ChipRank::Location),
            chip(30.0, ChipRank::Extra),
            chip(30.0, ChipRank::Zoom),
            chip(30.0, ChipRank::User),
        ];
        let hide: Vec<Step> = steps(&chips, 4, 0)
            .into_iter()
            .filter(|s| matches!(s, Step::HideChip(_)))
            .collect();
        assert_eq!(
            hide,
            vec![Step::HideChip(2), Step::HideChip(1), Step::HideChip(3)]
        );
    }

    #[test]
    fn a_single_button_does_not_fold_and_chips_with_a_short_text_shorten_first() {
        let chips = vec![ChipIn {
            w: 80.0,
            short_w: Some(40.0),
            rank: ChipRank::Multi,
        }];
        assert_eq!(
            steps(&chips, 1, 0),
            vec![
                Step::ShortenChips,
                Step::HideChip(0),
                Step::ShortenTitle,
                Step::HideTitle
            ]
        );
    }

    #[test]
    fn a_wide_header_shows_everything() {
        let chips = ssh_chips();
        let p = plan(&input(1000.0, &chips), &more);
        assert!(!p.folded);
        assert_eq!(p.fixed, 1);
        assert_eq!(p.chips, vec![ChipShow::Full; 3]);
        assert_eq!(p.title, TitleShow::Keep);
    }

    #[test]
    fn the_buttons_fold_before_any_chip_or_the_title_gives_way() {
        let chips = ssh_chips();
        // Everything: 5 buttons 120 + chips 142 + title 100 = 362; folded: 48 + 142 + 100 = 290.
        let h = input(300.0, &chips);
        assert_eq!(
            needed(&h, &plan(&input(1000.0, &chips), &more), &more),
            362.0
        );
        let p = plan(&h, &more);
        assert!(p.folded);
        assert_eq!(p.chips, vec![ChipShow::Full; 3]);
        assert_eq!(p.title, TitleShow::Keep);
    }

    #[test]
    fn then_chips_go_into_plus_n_while_location_and_title_stay() {
        let chips = ssh_chips();
        // Folded, user hidden: 48 + 34 + 64 + "+1" 25 + title 100 = 271.
        let p = plan(&input(275.0, &chips), &more);
        assert!(p.folded);
        assert_eq!(
            p.chips,
            vec![ChipShow::Full, ChipShow::Hidden, ChipShow::Full]
        );
        assert_eq!(p.title, TitleShow::Keep);
        assert_eq!(p.hidden(), 1);
    }

    #[test]
    fn the_title_is_shortened_only_after_all_other_chips_are_hidden() {
        let chips = ssh_chips();
        // Folded, both hidden, title kept: 48 + 34 + 26 + 100 = 208; title short: 148.
        let p = plan(&input(207.0, &chips), &more);
        assert_eq!(
            p.chips,
            vec![ChipShow::Full, ChipShow::Hidden, ChipShow::Hidden]
        );
        assert_eq!(p.title, TitleShow::Short);
        let p = plan(&input(208.0, &chips), &more);
        assert_eq!(p.title, TitleShow::Keep);
    }

    #[test]
    fn the_location_stays_as_a_symbol_after_title_and_buttons_and_goes_last() {
        let chips = ssh_chips();
        // Location symbol: 48 + 24 + 26 + 40 = 138.
        let p = plan(&input(140.0, &chips), &more);
        assert_eq!(p.chips[0], ChipShow::Symbol);
        assert_eq!(p.fixed, 1);
        assert_eq!(p.title, TitleShow::Short);
        // No room at all: everything gone but the "⋯" button and "+N".
        let p = plan(&input(10.0, &chips), &more);
        assert_eq!(p.fixed, 0);
        assert_eq!(p.title, TitleShow::Hidden);
        assert_eq!(p.chips, vec![ChipShow::Hidden; 3]);
    }

    #[test]
    fn a_long_title_does_not_push_out_the_buttons_beyond_its_keep_width() {
        let chips = ssh_chips();
        let h = HeaderIn {
            title_w: 900.0,
            ..input(120.0 + 142.0 + 120.0, &chips)
        };
        let p = plan(&h, &more);
        assert!(!p.folded);
        assert_eq!(p.title, TitleShow::Keep);
    }

    #[test]
    fn elide_cuts_with_an_ellipsis_and_keeps_what_fits() {
        let w = |s: &str| s.chars().count() as f32 * 10.0;
        assert_eq!(elide("README.md", 90.0, &w), "README.md");
        assert_eq!(elide("README.md", 50.0, &w), "READ…");
        assert_eq!(elide("ab cd", 40.0, &w), "ab…");
        assert_eq!(elide("README.md", 5.0, &w), "…");
    }
}
