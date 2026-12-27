//! The tag chips of a connection row, in the connections list and in the connection picker (Alt+G): what does not
//! fit is counted by a chip "+N" behind the shown ones.

use eframe::egui::{Id, Painter, Rect, Response, Sense, Ui};
use tangram_i18n::{Text, t};

use crate::style::{self, Tone};
use crate::view::zscale::sc;

/// Gap between two chips (points, before the zoom).
const GAP: f32 = 4.0;

/// Which tags of a row are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TagFit {
    /// Tags left out: the first `hidden` ones (the front ones go first).
    hidden: usize,
    /// Whether the chip "+N" is drawn; not even it may fit.
    more: bool,
}

/// Shares `room` points between the chips of the tags (`widths`, in their order) and the chip "+n" of the
/// left out ones (`more_width`). As many of the last tags as fit beside "+n" are shown.
fn fit_tags(widths: &[f32], more_width: &dyn Fn(usize) -> f32, gap: f32, room: f32) -> TagFit {
    let n = widths.len();
    let width_of = |shown: usize| -> f32 {
        let tags: f32 = widths[n - shown..].iter().sum();
        tags + gap * shown.saturating_sub(1) as f32
    };
    if width_of(n) <= room {
        return TagFit {
            hidden: 0,
            more: false,
        };
    }
    for shown in (0..n).rev() {
        let gap_to_more = if shown > 0 { gap } else { 0.0 };
        if width_of(shown) + gap_to_more + more_width(n - shown) <= room {
            return TagFit {
                hidden: n - shown,
                more: true,
            };
        }
    }
    TagFit {
        hidden: n,
        more: false,
    }
}

/// What [`paint_tag_chips`] drew.
pub(crate) struct TagChips {
    /// Left edge of what was painted (`right` if nothing).
    pub(crate) left: f32,
    /// The chip "+N" and the number of tags it stands for: the first ones of the list.
    pub(crate) more: Option<(Rect, usize)>,
}

/// Paints the tags as small chips right to left, the right edge at `right`, never further left than `min_x`.
/// What does not fit is counted by the chip "+N" at the right end (like the one of the block header).
pub(crate) fn paint_tag_chips(
    p: &Painter,
    right: f32,
    cy: f32,
    tags: &[String],
    min_x: f32,
) -> TagChips {
    let texts: Vec<Text> = tags.iter().map(|tag| Text::data(tag.clone())).collect();
    let widths: Vec<f32> = texts
        .iter()
        .map(|text| style::chip_width(p, text))
        .collect();
    let more_width = |n| style::chip_width(p, &t::block::more_chips(n));
    let fit = fit_tags(&widths, &more_width, sc(GAP), right - min_x);
    let mut x = right;
    let mut left = right;
    let mut chip = |text: &Text| {
        let rect = style::paint_chip_right(p, x, cy, text, Tone::Neutral);
        x = rect.min.x - sc(GAP);
        left = rect.min.x;
        rect
    };
    let more = fit
        .more
        .then(|| (chip(&t::block::more_chips(fit.hidden)), fit.hidden));
    for text in texts.iter().skip(fit.hidden).rev() {
        chip(text);
    }
    TagChips { left, more }
}

/// The tooltip of the chip "+N": the left out tags as chips, as the "+N" of the block header shows its chips.
/// Returns the response of the chip (hover only: a click still reaches the row below).
pub(crate) fn more_tags_tip(ui: &Ui, rect: Rect, id: Id, hidden: &[String]) -> Response {
    ui.interact(rect, id, Sense::hover()).on_hover_ui(|ui| {
        ui.horizontal_wrapped(|ui| {
            for tag in hidden {
                let text = Text::data(tag.clone());
                style::chip_colored(ui, &text, style::chip_colors(Tone::Neutral));
            }
        });
    })
}

#[cfg(test)]
mod tests {
    use eframe::egui::{
        Context, Event, Modifiers, PointerButton, Pos2, RawInput, Shape, pos2, vec2,
    };

    use super::*;

    const MORE: f32 = 20.0;

    fn fit(widths: &[f32], room: f32) -> TagFit {
        fit_tags(widths, &|_| MORE, 4.0, room)
    }

    fn fits(hidden: usize, more: bool) -> TagFit {
        TagFit { hidden, more }
    }

    #[test]
    fn all_tags_show_where_they_fit_without_a_count() {
        assert_eq!(fit(&[30.0, 40.0], 74.0), fits(0, false));
        assert_eq!(fit(&[], 0.0), fits(0, false));
        assert_eq!(fit(&[], -10.0), fits(0, false));
    }

    #[test]
    fn the_front_tags_go_into_the_count() {
        // 30 + 40 + 50 do not fit; the last one (50) with "+2" needs 74.
        assert_eq!(fit(&[30.0, 40.0, 50.0], 127.0), fits(1, true));
        assert_eq!(fit(&[30.0, 40.0, 50.0], 100.0), fits(2, true));
        assert_eq!(fit(&[30.0, 40.0, 50.0], 74.0), fits(2, true));
        assert_eq!(fit(&[30.0, 40.0, 50.0], 73.0), fits(3, true));
        assert_eq!(fit(&[30.0, 40.0, 50.0], 20.0), fits(3, true));
    }

    #[test]
    fn without_room_for_the_count_nothing_shows() {
        assert_eq!(fit(&[30.0, 40.0], 19.0), fits(2, false));
        assert_eq!(fit(&[30.0], -5.0), fits(1, false));
        // Not even a tag narrower than the count: it would stand for all without saying so.
        assert_eq!(fit(&[10.0, 10.0], 15.0), fits(2, false));
    }

    #[test]
    fn over_many_widths_the_chips_stay_in_their_room_and_as_many_as_possible_show() {
        let more = |n: usize| if n < 10 { 20.0 } else { 27.0 };
        let sets: [Vec<f32>; 4] = [
            vec![40.0],
            vec![30.0, 90.0, 25.0],
            vec![12.0; 14],
            vec![200.0, 18.0, 18.0],
        ];
        for widths in &sets {
            let n = widths.len();
            let used = |hidden: usize, with_more: bool| {
                let mut chips: Vec<f32> = widths[hidden..].to_vec();
                if with_more {
                    chips.push(more(hidden));
                }
                chips.iter().sum::<f32>() + 4.0 * chips.len().saturating_sub(1) as f32
            };
            let mut before = n;
            for room in -20..500 {
                let room = room as f32;
                let f = fit_tags(widths, &more, 4.0, room);
                if f.more {
                    assert!(f.hidden > 0 && used(f.hidden, true) <= room);
                    // One tag more would not fit.
                    assert!(used(f.hidden - 1, f.hidden > 1) > room);
                } else if f.hidden == 0 {
                    assert!(used(0, false) <= room);
                } else {
                    assert!(f.hidden == n && more(n) > room);
                }
                // A wider row never shows fewer tags.
                assert!(f.hidden <= before);
                before = f.hidden;
            }
            assert_eq!(before, 0);
        }
    }

    /// The texts painted in a frame: a row that is clickable as a whole with the chips of `tags` on it, the
    /// pointer at `pointer`. Returns the chip "+N" and whether the row below it was clicked.
    fn frame(
        ctx: &Context,
        time: f64,
        events: Vec<Event>,
        tags: &[String],
    ) -> (Option<Rect>, bool, Vec<String>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 200.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut more = None;
        let mut clicked = false;
        let mut out = ctx.run_ui(input, |ui| {
            let row = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 30.0));
            clicked = ui
                .interact(row, Id::unique("row"), Sense::click())
                .clicked();
            let chips = paint_tag_chips(ui.painter(), 390.0, 15.0, tags, 300.0);
            if let Some((rect, hidden)) = chips.more {
                more_tags_tip(ui, rect, Id::unique("more"), &tags[..hidden]);
                more = Some(rect);
            }
        });
        // No renderer: the font textures are thrown away.
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in out.shapes {
            if let Shape::Text(t) = clipped.shape {
                texts.push(t.galley.text().to_string());
            }
        }
        (more, clicked, texts)
    }

    #[test]
    fn the_tooltip_of_the_count_names_the_left_out_tags_and_a_click_reaches_the_row() {
        let tags: Vec<String> = ["alpha", "bravo", "charlie", "delta", "echo"]
            .map(String::from)
            .to_vec();
        let ctx = Context::default();
        let (chip, _, texts) = frame(&ctx, 0.0, Vec::new(), &tags);
        let chip = chip.expect("not all five tags fit into 90 points");
        let shown: Vec<&String> = tags.iter().filter(|t| texts.contains(t)).collect();
        let hidden = tags.len() - shown.len();
        assert!(hidden > 0 && texts.contains(&format!("+{hidden}")));

        let mut texts = Vec::new();
        for step in 1..10 {
            let events = vec![Event::PointerMoved(chip.center())];
            let events = if step == 1 { events } else { Vec::new() };
            texts = frame(&ctx, f64::from(step), events, &tags).2;
        }
        // Every tag is painted now: the shown ones in the row, the others in the tooltip.
        assert!(tags.iter().all(|t| texts.contains(t)), "{texts:?}");

        let button = |pressed| Event::PointerButton {
            pos: chip.center(),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&ctx, 20.0, vec![button(true)], &tags);
        assert!(frame(&ctx, 20.05, vec![button(false)], &tags).1);
    }
}
