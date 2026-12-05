//! Mouse wheel control for sliders and number fields.
//!
//! One wheel notch is one step of the setting; with Shift one tenth of a step. The value is
//! applied at once (shown in slider and field), the write to the config file is throttled:
//! it happens once the wheel has been quiet for [`SETTLE`]. While the pointer is over the
//! control the wheel input is consumed, so the page does not scroll along.
//!
//! Reusable: any slider calls [`wheel_edit`] with the rectangle of slider and field.

use std::time::Duration;

use eframe::egui::{self, Id, MouseWheelUnit, Rect};

/// Wheel quiet time after which the value is committed (written).
pub(crate) const SETTLE: Duration = Duration::from_millis(300);
/// Touchpad scrolling in points that counts as one notch.
const POINTS_PER_NOTCH: f32 = 40.0;
/// A page-wise wheel unit counts as this many notches.
const NOTCHES_PER_PAGE: f32 = 3.0;

/// Notches (positive = wheel up = increase) of one wheel event.
pub(crate) fn notches_of(unit: MouseWheelUnit, delta: f32) -> f32 {
    match unit {
        MouseWheelUnit::Line => delta,
        MouseWheelUnit::Page => delta * NOTCHES_PER_PAGE,
        MouseWheelUnit::Point => delta / POINTS_PER_NOTCH,
    }
}

/// Adds `add` notches to the remainder `acc` and returns the whole notches now available;
/// the fraction stays in `acc` (touchpads deliver many small deltas).
pub(crate) fn take_whole(acc: &mut f32, add: f32) -> i32 {
    *acc += add;
    let whole = acc.trunc();
    *acc -= whole;
    whole as i32
}

/// The value after `notches` steps of `step` (a tenth with `fine`), clamped to `min..=max` and
/// rounded to the step grid.
pub(crate) fn apply_notches(
    value: f64,
    notches: i32,
    step: f64,
    fine: bool,
    min: f64,
    max: f64,
) -> f64 {
    let eff = if fine { step / 10.0 } else { step };
    if !(eff.is_finite() && eff > 0.0) {
        return value.clamp(min, max);
    }
    let moved = value + f64::from(notches) * eff;
    let snapped = (moved / eff).round() * eff;
    // Remove float noise (0.30000000000000004), then keep the range.
    let clean = (snapped * 1e6).round() / 1e6;
    clean.clamp(min, max)
}

/// State of a wheel edit under way.
#[derive(Clone, Copy)]
struct Edit {
    value: f64,
    acc: f32,
    last: f64,
}

/// Result of [`wheel_edit`] while a wheel edit is active.
pub(crate) struct WheelEdit {
    /// The value to show (slider and field).
    pub value: f64,
    /// The wheel has been quiet: write `value` now.
    pub commit: bool,
}

/// The value of a wheel edit under way (not yet written), to show in slider and field.
pub(crate) fn shown_value(ui: &egui::Ui, id: Id) -> Option<f64> {
    ui.ctx().data(|d| d.get_temp::<Edit>(id)).map(|e| e.value)
}

/// Handles the wheel over `area` (slider and number field of one setting). `current` is the
/// stored value. Returns `Some` while a wheel edit is active or just ended; the caller shows
/// `value` and writes it when `commit` is set. Not active while a text field is being typed in
/// (the wheel is still consumed, so the page stays put).
pub(crate) fn wheel_edit(
    ui: &egui::Ui,
    id: Id,
    area: Rect,
    current: f64,
    range: (f64, f64),
    step: f64,
) -> Option<WheelEdit> {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let mut edit: Option<Edit> = ctx.data(|d| d.get_temp(id));
    if ui.rect_contains_pointer(area) {
        let (notches, fine) = ctx.input(|i| {
            let mut n = 0.0_f32;
            for e in &i.events {
                if let egui::Event::MouseWheel { unit, delta, .. } = e {
                    // Shift may turn the wheel into horizontal scrolling.
                    n += notches_of(*unit, delta.y + delta.x);
                }
            }
            (n, i.modifiers.shift)
        });
        if notches != 0.0 || ctx.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO) {
            // Consume: the page must not scroll.
            ctx.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
        }
        if notches != 0.0 && !ctx.egui_wants_keyboard_input() {
            let mut e = edit.unwrap_or(Edit {
                value: current,
                acc: 0.0,
                last: now,
            });
            let whole = take_whole(&mut e.acc, notches);
            e.value = apply_notches(e.value, whole, step, fine, range.0, range.1);
            e.last = now;
            edit = Some(e);
            ctx.request_repaint();
        }
    }
    let e = edit?;
    let quiet = now - e.last >= SETTLE.as_secs_f64();
    if quiet {
        ctx.data_mut(|d| d.remove::<Edit>(id));
    } else {
        ctx.data_mut(|d| d.insert_temp(id, e));
        ctx.request_repaint_after(SETTLE);
    }
    Some(WheelEdit {
        value: e.value,
        commit: quiet,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notch_units() {
        assert_eq!(notches_of(MouseWheelUnit::Line, 1.0), 1.0);
        assert_eq!(notches_of(MouseWheelUnit::Line, -2.0), -2.0);
        assert_eq!(notches_of(MouseWheelUnit::Point, 20.0), 0.5);
        assert_eq!(notches_of(MouseWheelUnit::Page, 1.0), 3.0);
    }

    #[test]
    fn touchpad_deltas_accumulate() {
        let mut acc = 0.0;
        assert_eq!(take_whole(&mut acc, 0.4), 0);
        assert_eq!(take_whole(&mut acc, 0.4), 0);
        assert_eq!(take_whole(&mut acc, 0.4), 1);
        assert!((acc - 0.2).abs() < 1e-6);
        assert_eq!(take_whole(&mut acc, -1.5), -1);
        assert!((acc + 0.3).abs() < 1e-6);
    }

    #[test]
    fn steps_and_fine_steps() {
        assert_eq!(apply_notches(14.0, 1, 0.5, false, 6.0, 40.0), 14.5);
        assert_eq!(apply_notches(14.0, -3, 0.5, false, 6.0, 40.0), 12.5);
        assert_eq!(apply_notches(14.0, 1, 0.5, true, 6.0, 40.0), 14.05);
        assert_eq!(apply_notches(1.0, 2, 0.05, false, 0.5, 3.0), 1.1);
    }

    #[test]
    fn range_and_rounding() {
        assert_eq!(apply_notches(39.8, 5, 0.5, false, 6.0, 40.0), 40.0);
        assert_eq!(apply_notches(6.2, -5, 0.5, false, 6.0, 40.0), 6.0);
        // Off-grid value snaps to the grid, no float noise.
        assert_eq!(
            apply_notches(0.30000000000000004, 1, 0.05, false, 0.0, 1.0),
            0.35
        );
        assert_eq!(apply_notches(0.1, 2, 0.1, false, 0.0, 1.0), 0.3);
        assert_eq!(apply_notches(5.0, 1, 0.0, false, 0.0, 1.0), 1.0);
    }
}
