//! Zoom of single blocks (`block:zoom-*`, Ctrl+mouse wheel over a block). The value lives in
//! `BlockSpec::Terminal::zoom_percent` (so the session can be saved with it); the global zoom
//! (`app:zoom-*`) applies on top.

use tangram_layout::DEFAULT_ZOOM_PERCENT;

/// Smallest and largest block zoom in percent.
pub const MIN_PERCENT: u16 = 50;
pub const MAX_PERCENT: u16 = 300;
/// Factor per step (like the global zoom).
const STEP: f32 = 1.1;
/// Wheel distance in points that counts as one notch (touchpads report points).
pub const POINTS_PER_NOTCH: f32 = 50.0;

/// One step larger (at least +1 %), within the limits.
pub fn step_in(percent: u16) -> u16 {
    let next = (f32::from(percent) * STEP).round() as u16;
    next.max(percent.saturating_add(1))
        .clamp(MIN_PERCENT, MAX_PERCENT)
}

/// One step smaller (at least -1 %), within the limits.
pub fn step_out(percent: u16) -> u16 {
    let next = (f32::from(percent) / STEP).round() as u16;
    next.min(percent.saturating_sub(1))
        .clamp(MIN_PERCENT, MAX_PERCENT)
}

/// `steps` steps in (positive) or out (negative).
pub fn step_by(mut percent: u16, steps: i32) -> u16 {
    for _ in 0..steps.unsigned_abs().min(50) {
        percent = if steps > 0 {
            step_in(percent)
        } else {
            step_out(percent)
        };
    }
    percent
}

/// The block's factor on the font size.
pub fn factor(percent: u16) -> f32 {
    f32::from(percent.clamp(MIN_PERCENT, MAX_PERCENT)) / 100.0
}

/// Reset value.
pub const fn reset() -> u16 {
    DEFAULT_ZOOM_PERCENT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_symmetric_and_bounded() {
        assert_eq!(step_in(100), 110);
        assert_eq!(step_in(110), 121);
        assert_eq!(step_out(121), 110);
        assert_eq!(step_out(110), 100);
        assert_eq!(step_out(100), 91);
        assert_eq!(step_in(91), 100);
        // Walk up and down again: back at 100.
        let up = step_by(100, 5);
        assert_eq!(step_by(up, -5), 100);
        assert_eq!(step_by(100, 100), MAX_PERCENT);
        assert_eq!(step_by(100, -100), MIN_PERCENT);
        assert_eq!(step_in(MAX_PERCENT), MAX_PERCENT);
        assert_eq!(step_out(MIN_PERCENT), MIN_PERCENT);
        assert_eq!(step_by(120, 0), 120);
    }

    #[test]
    fn factor_and_reset() {
        assert_eq!(factor(100), 1.0);
        assert_eq!(factor(150), 1.5);
        assert_eq!(factor(10), 0.5);
        assert_eq!(reset(), 100);
    }
}
