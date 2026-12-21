//! The scroll bar of the drawn views, lists and popups: where the thumb lies, how it is drawn and how the
//! pointer moves it. The wheel stays with each view (it scrolls the view's own unit: rows, lines, points).
//!
//! A bar is a [`ScrollBar`]: the `track` (the column the thumb moves in), the part of the content that is
//! shown (`shown`, 0..1) and the position (`pos`, 0 = top, 1 = bottom). [`ScrollBar::show`] lets the pointer
//! move it and answers the new position; the caller turns it into its own scroll offset.

use eframe::egui::{self, Color32, Id, Pos2, Rect, Sense, pos2, vec2};

use super::ui;
use super::zscale;

/// How a bar looks: the thumb's least length, corner radius and colour. The thumb is as wide as the track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BarLook {
    pub(crate) min_len: f32,
    pub(crate) radius: f32,
    pub(crate) color: Color32,
}

/// Width of the standard thumb (points, before the zoom).
const WIDTH: f32 = 5.0;
/// Least length of the standard thumb (points, before the zoom).
const MIN_LEN: f32 = 18.0;
/// Corner radius of the standard thumb (points; not zoomed, like before).
const RADIUS: f32 = 2.5;
/// Gap between the standard track and the edge of its area (points, before the zoom).
const INSET: f32 = 2.0;
/// Extra width on each side of a track that still catches the pointer (points, before the zoom).
const GRIP: f32 = 3.0;

impl BarLook {
    /// The bar of the drawn views (the directory block's), at the zoom of the view that paints.
    pub(crate) fn standard() -> Self {
        Self::zoomed(zscale::get())
    }

    /// The standard bar at the zoom factor `z` (for a view that scales its sizes by hand).
    pub(crate) fn zoomed(z: f32) -> Self {
        Self {
            min_len: MIN_LEN * z,
            radius: RADIUS,
            color: ui::SCROLLBAR.c(),
        }
    }
}

/// The standard track at the right edge of `area`: [`WIDTH`] wide, [`INSET`] away from the right, top
/// and bottom edge, at the zoom factor `z`.
pub(crate) fn track_in(area: Rect, z: f32) -> Rect {
    Rect::from_min_max(
        pos2(area.max.x - (INSET + WIDTH) * z, area.min.y + INSET * z),
        pos2(area.max.x - INSET * z, area.max.y - INSET * z),
    )
}

/// [`track_in`] at the zoom of the view that paints.
pub(crate) fn track(area: Rect) -> Rect {
    track_in(area, zscale::get())
}

/// The standard thumb column in a strip reserved for the bar (as high as the strip): [`WIDTH`] wide,
/// [`INSET`] away from its right edge.
pub(crate) fn track_column(strip: Rect) -> Rect {
    let z = zscale::get();
    Rect::from_min_max(
        pos2(strip.max.x - (INSET + WIDTH) * z, strip.min.y),
        pos2(strip.max.x - INSET * z, strip.max.y),
    )
}

/// How the pointer moves the thumb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarDrag {
    /// A press or drag anywhere on the track puts the thumb's middle under the pointer.
    Jump,
    /// Dragging the thumb keeps the point where it was grabbed; dragging from the track outside the thumb
    /// grabs its middle. A click alone does nothing.
    Grab,
    /// Dragging moves the thumb by the pointer's movement.
    Follow,
}

/// A scroll bar to show (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollBar {
    /// The column the thumb moves in (the thumb is as wide as the track).
    pub(crate) track: Rect,
    /// The area that catches the pointer.
    pub(crate) hit: Rect,
    /// Part of the content that is shown, 0..1.
    pub(crate) shown: f32,
    /// Position, 0 = top, 1 = bottom.
    pub(crate) pos: f32,
    pub(crate) look: BarLook,
}

impl ScrollBar {
    /// A bar in `track` showing `view` of `content` (any unit: points, rows), scrolled by `scroll` of at
    /// most `max_scroll`. The pointer is caught [`GRIP`] beyond the track on each side.
    pub(crate) fn new(track: Rect, view: f32, content: f32, scroll: f32, max_scroll: f32) -> Self {
        Self::with_fraction(track, fraction(view, content), fraction(scroll, max_scroll))
    }

    /// A bar in `track` from the shown part and the position directly (both 0..1).
    pub(crate) fn with_fraction(track: Rect, shown: f32, pos: f32) -> Self {
        Self {
            track,
            hit: track.expand2(vec2(zscale::sc(GRIP), 0.0)),
            shown,
            pos,
            look: BarLook::standard(),
        }
    }

    /// The same bar with another look.
    pub(crate) fn look(self, look: BarLook) -> Self {
        Self { look, ..self }
    }

    /// The same bar catching the pointer in `hit`.
    pub(crate) fn hit(self, hit: Rect) -> Self {
        Self { hit, ..self }
    }

    /// Where the thumb lies.
    pub(crate) fn thumb(&self) -> Rect {
        let len = self.thumb_len();
        let y = self.track.min.y + (self.track.height() - len) * self.pos.clamp(0.0, 1.0);
        Rect::from_min_size(pos2(self.track.min.x, y), vec2(self.track.width(), len))
    }

    /// Length of the thumb: the shown part of the track, at least the look's least length, at most the track.
    fn thumb_len(&self) -> f32 {
        let h = self.track.height().max(0.0);
        (h * self.shown.clamp(0.0, 1.0))
            .max(self.look.min_len)
            .min(h)
    }

    /// The track length the thumb's top moves along (at least 1, so that dividing by it is safe).
    fn free(&self) -> f32 {
        (self.track.height() - self.thumb_len()).max(1.0)
    }

    /// Position for a press at `y` with [`BarDrag::Jump`]: the thumb's middle under the pointer.
    pub(crate) fn jump_to(&self, y: f32) -> f32 {
        ((y - self.track.min.y - self.thumb_len() / 2.0) / self.free()).clamp(0.0, 1.0)
    }

    /// Position for the pointer at `y` with the thumb grabbed `grab` below its top ([`BarDrag::Grab`]).
    pub(crate) fn grab_to(&self, y: f32, grab: f32) -> f32 {
        ((y - grab - self.track.min.y) / self.free()).clamp(0.0, 1.0)
    }

    /// Where a drag that starts at `at` grabs the thumb: the point under the pointer when it is on the
    /// thumb, else the middle.
    pub(crate) fn grab_at(&self, at: Pos2) -> f32 {
        let thumb = self.thumb();
        if thumb.contains(at) {
            at.y - thumb.min.y
        } else {
            thumb.height() / 2.0
        }
    }

    /// Position after the pointer moved by `dy` with [`BarDrag::Follow`].
    pub(crate) fn follow(&self, dy: f32) -> f32 {
        (self.pos.clamp(0.0, 1.0) + dy / self.free()).clamp(0.0, 1.0)
    }

    /// Draws the bar without any pointer handling.
    pub(crate) fn paint(&self, p: &egui::Painter) {
        p.rect_filled(self.thumb(), self.look.radius, self.look.color);
    }

    /// Lets the pointer move the thumb as `drag` says (`id` names the bar), draws the bar (at the new place)
    /// and answers the new position when the pointer moved it.
    pub(crate) fn show(
        &self,
        ui: &egui::Ui,
        p: &egui::Painter,
        id: Id,
        drag: BarDrag,
    ) -> Option<f32> {
        let sense = match drag {
            BarDrag::Follow => Sense::drag(),
            BarDrag::Jump | BarDrag::Grab => Sense::click_and_drag(),
        };
        let resp = ui.interact(self.hit, id, sense);
        let at = resp.interact_pointer_pos();
        let to = match drag {
            BarDrag::Jump => at
                .filter(|_| resp.dragged() || resp.clicked())
                .map(|at| self.jump_to(at.y)),
            BarDrag::Grab => {
                let key = id.with("grab");
                if resp.drag_started()
                    && let Some(at) = at
                {
                    ui.data_mut(|d| d.insert_temp(key, self.grab_at(at)));
                }
                let grab = ui.data(|d| d.get_temp::<f32>(key));
                if resp.drag_stopped() {
                    ui.data_mut(|d| d.remove::<f32>(key));
                }
                match (grab, at) {
                    (Some(g), Some(at)) if resp.dragged() => Some(self.grab_to(at.y, g)),
                    _ => None,
                }
            }
            BarDrag::Follow => resp.dragged().then(|| self.follow(resp.drag_delta().y)),
        };
        // Drawn where the pointer just put it.
        let shown = Self {
            pos: to.unwrap_or(self.pos),
            ..*self
        };
        shown.paint(p);
        to
    }
}

/// `part / whole` within 0..1 (0 for a whole that is not positive).
pub(crate) fn fraction(part: f32, whole: f32) -> f32 {
    if whole > 0.0 {
        (part / whole).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(track_h: f32, shown: f32, pos: f32) -> ScrollBar {
        let track = Rect::from_min_size(pos2(100.0, 10.0), vec2(5.0, track_h));
        ScrollBar::with_fraction(track, shown, pos).look(BarLook::zoomed(1.0))
    }

    #[test]
    fn the_thumb_shows_the_part_and_the_position() {
        let b = bar(200.0, 0.25, 0.0);
        assert_eq!(
            b.thumb(),
            Rect::from_min_size(pos2(100.0, 10.0), vec2(5.0, 50.0))
        );
        let b = bar(200.0, 0.25, 1.0);
        assert_eq!(b.thumb().max.y, 210.0);
        let b = bar(200.0, 0.25, 0.5);
        assert_eq!(b.thumb().min.y, 10.0 + 75.0);
    }

    #[test]
    fn the_thumb_keeps_its_least_length_but_stays_in_the_track() {
        assert_eq!(bar(200.0, 0.01, 0.0).thumb().height(), MIN_LEN);
        let zoomed = ScrollBar::with_fraction(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(5.0, 200.0)),
            0.01,
            0.0,
        )
        .look(BarLook::zoomed(2.0));
        assert_eq!(zoomed.thumb().height(), 2.0 * MIN_LEN);
        // A track shorter than the least length: the thumb fills it.
        assert_eq!(bar(10.0, 0.01, 0.7).thumb(), bar(10.0, 0.01, 0.0).track);
    }

    #[test]
    fn positions_out_of_range_are_clamped() {
        assert_eq!(bar(200.0, 0.25, -1.0).thumb().min.y, 10.0);
        assert_eq!(bar(200.0, 0.25, 7.0).thumb().max.y, 210.0);
        assert_eq!(bar(200.0, 3.0, 0.0).thumb().height(), 200.0);
    }

    #[test]
    fn new_takes_any_unit() {
        let track = Rect::from_min_size(pos2(0.0, 0.0), vec2(5.0, 100.0));
        let b = ScrollBar::new(track, 30.0, 120.0, 45.0, 90.0);
        assert_eq!(b.shown, 0.25);
        assert_eq!(b.pos, 0.5);
        // Nothing to scroll: at the top.
        assert_eq!(ScrollBar::new(track, 30.0, 0.0, 5.0, 0.0).pos, 0.0);
    }

    #[test]
    fn a_jump_puts_the_middle_of_the_thumb_under_the_pointer() {
        let b = bar(200.0, 0.25, 0.0);
        // Thumb 50 long, free 150; the middle at y = 10 + 25 + 75 is half way.
        assert_eq!(b.jump_to(110.0), 0.5);
        assert_eq!(b.jump_to(0.0), 0.0);
        assert_eq!(b.jump_to(500.0), 1.0);
        // The thumb at the answered position has its middle under the pointer.
        let moved = bar(200.0, 0.25, b.jump_to(90.0));
        assert_eq!(moved.thumb().center().y, 90.0);
    }

    #[test]
    fn a_grab_keeps_the_point_where_the_thumb_was_taken() {
        let b = bar(200.0, 0.25, 0.0);
        // Taken 20 below its top (on the thumb), then moved down by 30.
        let g = b.grab_at(pos2(102.0, 30.0));
        assert_eq!(g, 20.0);
        let to = b.grab_to(60.0, g);
        assert_eq!(to, 30.0 / 150.0);
        assert_eq!(bar(200.0, 0.25, to).thumb().min.y, 40.0);
        // Taken on the track below the thumb, or beside it: at its middle.
        assert_eq!(b.grab_at(pos2(102.0, 150.0)), 25.0);
        assert_eq!(b.grab_at(pos2(95.0, 30.0)), 25.0);
        assert_eq!(b.grab_to(1000.0, 25.0), 1.0);
    }

    #[test]
    fn follow_moves_by_the_pointer_movement() {
        let b = bar(200.0, 0.25, 0.2);
        assert!((b.follow(15.0) - 0.3).abs() < 1e-6);
        assert_eq!(b.follow(-1000.0), 0.0);
        assert_eq!(b.follow(1000.0), 1.0);
    }

    #[test]
    fn the_standard_track_sits_at_the_right_edge() {
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(300.0, 200.0));
        assert_eq!(
            track_in(area, 1.0),
            Rect::from_min_max(pos2(293.0, 2.0), pos2(298.0, 198.0))
        );
        assert_eq!(track_in(area, 2.0).width(), 10.0);
    }

    #[test]
    fn fraction_of_nothing_is_zero() {
        assert_eq!(fraction(5.0, 0.0), 0.0);
        assert_eq!(fraction(5.0, 10.0), 0.5);
        assert_eq!(fraction(50.0, 10.0), 1.0);
    }
}
