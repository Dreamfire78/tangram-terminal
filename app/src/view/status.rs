//! Status lines of the block views (directory, processes, table, picture): what is shown for
//! which width. Nothing is cut off at the edge and the left and right text never overlap: the
//! less important parts are left out (or shortened with "…") and a tooltip shows the full text.

use eframe::egui::{self, Align2, Color32, FontId, Id, Rect, Sense, pos2};

use tangram_i18n::Text;
use tangram_i18n_egui::{PainterText, ResponseText};

use super::ui::DIM;

/// Gap between the left and the right part of a status line.
const GAP: f32 = 16.0;

/// Shortest width worth showing for a shortened right text.
const MIN_RIGHT_W: f32 = 60.0;

/// `text` shortened with "…" so that it is at most `max_w` wide according to `measure` (unchanged if it fits;
/// only "…" if not even one character fits). Spaces in front of the "…" are dropped.
pub(crate) fn ellipsize(text: &str, max_w: f32, measure: &dyn Fn(&str) -> f32) -> String {
    match fitting_prefix(text, max_w, measure) {
        None => text.to_owned(),
        Some(prefix) => format!("{}…", prefix.trim_end()),
    }
}

/// Like [`ellipsize`], but keeps spaces in front of the "…".
pub(crate) fn ellipsize_keep_spaces(
    text: &str,
    max_w: f32,
    measure: &dyn Fn(&str) -> f32,
) -> String {
    match fitting_prefix(text, max_w, measure) {
        None => text.to_owned(),
        Some(prefix) => prefix + "…",
    }
}

/// `None` if `text` fits in `max_w`; otherwise its longest prefix (whole characters) that fits together with
/// "…" (widths grow with the length, so a binary search finds it).
fn fitting_prefix(text: &str, max_w: f32, measure: &dyn Fn(&str) -> f32) -> Option<String> {
    if measure(text) <= max_w {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        if measure(&cand) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Some(chars[..lo].iter().collect())
}

/// The segments joined by `sep`; trailing (least important) segments are dropped until the text
/// fits in `max_w`; if even the first does not fit it is shortened with "…".
pub(crate) fn fit_segments(
    segs: &[String],
    sep: &str,
    max_w: f32,
    measure: &dyn Fn(&str) -> f32,
) -> String {
    let mut n = segs.len();
    while n > 1 {
        let joined = segs[..n].join(sep);
        if measure(&joined) <= max_w {
            return joined;
        }
        n -= 1;
    }
    ellipsize(segs.first().map_or("", String::as_str), max_w, measure)
}

/// What a status line shows for a given width.
#[derive(Debug, PartialEq)]
pub(crate) struct Plan {
    /// Left text (segments, possibly shortened).
    pub left: String,
    /// Right text, if it fits (a shrinkable one possibly shortened).
    pub right: Option<String>,
}

/// Decides what fits: the left segments have priority; the right text is drawn only if it fits
/// next to the full left text (a `shrinkable` right text may be shortened to the room left).
pub(crate) fn plan(
    left: &[String],
    sep: &str,
    right: &str,
    shrinkable: bool,
    avail: f32,
    measure: &dyn Fn(&str) -> f32,
) -> Plan {
    let full_left = left.join(sep);
    let only_left = || Plan {
        left: fit_segments(left, sep, avail, measure),
        right: None,
    };
    if right.is_empty() {
        return only_left();
    }
    let lw = measure(&full_left);
    if lw + GAP + measure(right) <= avail {
        return Plan {
            left: full_left,
            right: Some(right.to_owned()),
        };
    }
    let room = avail - lw - GAP;
    if shrinkable && room >= MIN_RIGHT_W {
        return Plan {
            left: full_left,
            right: Some(ellipsize(right, room, measure)),
        };
    }
    only_left()
}

/// Draws the text of a status line into `rect` (`pad` from the edges), see [`plan`]. A tooltip
/// shows the full text when something was left out.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: Id,
    pad: f32,
    left: &[String],
    sep: &str,
    right: &str,
    shrinkable: bool,
    left_font: FontId,
    right_font: FontId,
    right_color: Color32,
) {
    let avail = (rect.width() - 2.0 * pad).max(0.0);
    // Planned with the left font (the right text is not larger): a safe over-estimate.
    let measure = |t: &str| {
        p.layout_no_wrap_t(Text::data(t), left_font.clone(), Color32::WHITE)
            .size()
            .x
    };
    let plan = plan(left, sep, right, shrinkable, avail, &measure);
    let clip = p.with_clip_rect(rect.intersect(p.clip_rect()));
    // The texts are resolved by the caller at draw time (the status line cuts them to the width).
    clip.text_t(
        pos2(rect.min.x + pad, rect.center().y),
        Align2::LEFT_CENTER,
        Text::data(&plan.left),
        left_font,
        DIM.c(),
    );
    if let Some(r) = &plan.right {
        clip.text_t(
            pos2(rect.max.x - pad, rect.center().y),
            Align2::RIGHT_CENTER,
            Text::data(r),
            right_font,
            right_color,
        );
    }
    let full = left.join(sep);
    let right_whole = plan.right.as_deref() == Some(right);
    if plan.left != full || (!right.is_empty() && !right_whole) {
        let tip = if right.is_empty() {
            full
        } else {
            format!("{full}\n{right}")
        };
        ui.interact(rect, id, Sense::hover())
            .on_hover_t(Text::data(tip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 units per character.
    fn m(t: &str) -> f32 {
        t.chars().count() as f32 * 10.0
    }

    #[test]
    fn ellipsize_fits_or_cuts() {
        assert_eq!(ellipsize("abc", 30.0, &m), "abc");
        assert_eq!(ellipsize("abcdef", 40.0, &m), "abc…");
        assert_eq!(ellipsize("abcdef", 5.0, &m), "…");
        assert_eq!(ellipsize("ab  cdef", 40.0, &m), "ab…");
        assert_eq!(ellipsize("README.md", 50.0, &m), "READ…");
        assert_eq!(ellipsize("ab cd", 40.0, &m), "ab…");
    }

    #[test]
    fn ellipsize_keep_spaces_cuts_at_character_boundaries() {
        assert_eq!(ellipsize_keep_spaces("a.md", 100.0, &m), "a.md");
        assert_eq!(
            ellipsize_keep_spaces("config.toml", 110.0, &m),
            "config.toml"
        );
        assert_eq!(
            ellipsize_keep_spaces("configuration.toml", 70.0, &m),
            "config…"
        );
        assert_eq!(ellipsize_keep_spaces("abc", 5.0, &m), "…");
        assert_eq!(ellipsize_keep_spaces("ä€😀xyz", 40.0, &m), "ä€😀…");
        assert_eq!(ellipsize_keep_spaces("ab cd", 40.0, &m), "ab …");
    }

    #[test]
    fn segments_drop_from_the_end() {
        let segs: Vec<String> = ["aaa", "bbb", "ccc"].map(String::from).to_vec();
        assert_eq!(fit_segments(&segs, "-", 110.0, &m), "aaa-bbb-ccc");
        assert_eq!(fit_segments(&segs, "-", 100.0, &m), "aaa-bbb");
        assert_eq!(fit_segments(&segs, "-", 35.0, &m), "aaa");
        assert_eq!(fit_segments(&segs, "-", 25.0, &m), "a…");
    }

    #[test]
    fn right_part_only_when_it_fits() {
        let left: Vec<String> = vec!["12345".into()];
        let both = plan(&left, "", "xyz", false, 200.0, &m);
        assert_eq!(both.right.as_deref(), Some("xyz"));
        // 50 + 16 + 30 = 96 > 90: the right part is dropped, the left stays whole.
        let narrow = plan(&left, "", "xyz", false, 90.0, &m);
        assert_eq!(narrow.right, None);
        assert_eq!(narrow.left, "12345");
        // Too narrow even for the left part: shortened.
        let tiny = plan(&left, "", "xyz", false, 30.0, &m);
        assert_eq!(tiny.left, "12…");
    }

    #[test]
    fn shrinkable_right_part_is_shortened() {
        let left: Vec<String> = vec!["12345".into()];
        let p = plan(&left, "", "abcdefghij", true, 190.0, &m);
        assert_eq!(p.right.as_deref(), Some("abcdefghij"));
        let p = plan(&left, "", "abcdefghij", true, 150.0, &m);
        assert_eq!(p.right.as_deref(), Some("abcdefg…"));
        let p = plan(&left, "", "abcdefghij", true, 100.0, &m);
        assert_eq!(p.right, None);
    }
}
