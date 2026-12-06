//! Zoom of the drawn views: a scale for the frame of one block, set while the view paints.
//!
//! The directory, log, connections, system and process views (and the other drawn views) draw
//! with fixed point sizes. While one of them paints, a [`Scope`] holds its factor: the global
//! zoom (`app:zoom-*`, [`set_global`]) times the block zoom; [`ui::font`](super::ui::font) and
//! [`sc`] multiply sizes with it, so fonts, row heights and gaps follow the zoom together.
//! Outside a scope the factor is 1 (tab bar, block titles, popups, settings, RDP), so the global
//! zoom only reaches the content of the blocks.

use std::cell::Cell;

use eframe::egui::{FontFamily, FontId};
use tangram_layout::DEFAULT_ZOOM_PERCENT;

/// Limits of the global zoom factor (as `app:zoom-*` steps it).
pub(crate) const GLOBAL_MIN: f32 = 0.5;
pub(crate) const GLOBAL_MAX: f32 = 3.0;

thread_local! {
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static GLOBAL: Cell<f32> = const { Cell::new(1.0) };
}

/// The global zoom within its limits (1 for a value that is not a number).
pub(crate) fn clamp_global(global: f32) -> f32 {
    if global.is_finite() {
        global.clamp(GLOBAL_MIN, GLOBAL_MAX)
    } else {
        1.0
    }
}

/// Factor of a block's content: the global zoom times the block zoom `percent` (100 = 1.0).
pub(crate) fn combined(global: f32, percent: u16) -> f32 {
    clamp_global(global) * crate::zoom::factor(percent)
}

/// Sets the global zoom (the app does it whenever `app:zoom-*` or the settings change it).
pub(crate) fn set_global(global: f32) {
    GLOBAL.with(|c| c.set(clamp_global(global)));
}

/// The global zoom in effect.
pub(crate) fn global() -> f32 {
    GLOBAL.with(Cell::get)
}

/// The factor in effect.
pub(crate) fn get() -> f32 {
    SCALE.with(Cell::get)
}

/// A size in points scaled by the zoom.
pub(crate) fn sc(x: f32) -> f32 {
    x * get()
}

/// A monospace font scaled by the zoom.
pub(crate) fn mono(size: f32) -> FontId {
    FontId::new(sc(size), FontFamily::Monospace)
}

/// Sets the factor for the lifetime of the value (restores the previous one on drop).
pub(crate) struct Scope(f32);

impl Scope {
    /// `percent`: the block zoom (100 = 1.0); the global zoom applies on top.
    pub fn new(percent: u16) -> Self {
        Self(SCALE.with(|c| c.replace(combined(global(), percent))))
    }

    /// A view without an own block zoom: only the global zoom.
    pub fn global() -> Self {
        Self::new(DEFAULT_ZOOM_PERCENT)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        SCALE.with(|c| c.set(self.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sets the global zoom for a test and puts it back afterwards.
    struct Global(f32);

    impl Global {
        fn set(g: f32) -> Self {
            let old = global();
            set_global(g);
            Self(old)
        }
    }

    impl Drop for Global {
        fn drop(&mut self) {
            set_global(self.0);
        }
    }

    #[test]
    fn scope_scales_and_restores() {
        assert_eq!(sc(10.0), 10.0);
        {
            let _z = Scope::new(150);
            assert_eq!(sc(10.0), 15.0);
            assert_eq!(super::super::ui::font(12.0).size, 18.0);
            {
                let _inner = Scope::new(50);
                assert_eq!(sc(10.0), 5.0);
            }
            assert_eq!(sc(10.0), 15.0);
        }
        assert_eq!(sc(10.0), 10.0);
    }

    #[test]
    fn combined_is_global_times_block() {
        assert_eq!(combined(1.0, 100), 1.0);
        assert_eq!(combined(1.5, 100), 1.5);
        assert_eq!(combined(1.0, 150), 1.5);
        assert!((combined(1.5, 200) - 3.0).abs() < 1e-6);
        assert!((combined(0.5, 50) - 0.25).abs() < 1e-6);
        // Out of range or not a number: limited / ignored.
        assert_eq!(combined(10.0, 100), GLOBAL_MAX);
        assert_eq!(combined(0.1, 100), GLOBAL_MIN);
        assert_eq!(combined(f32::NAN, 120), 1.2);
        assert_eq!(combined(f32::INFINITY, 100), 1.0);
        // The block zoom keeps its own limits.
        assert_eq!(combined(2.0, 1000), 6.0);
    }

    #[test]
    fn global_zoom_reaches_scopes_only() {
        let _g = Global::set(1.5);
        assert_eq!(global(), 1.5);
        // Outside a view: tab bar, titles, menus stay as they are.
        assert_eq!(sc(10.0), 10.0);
        assert_eq!(super::super::ui::font(12.0).size, 12.0);
        {
            let _z = Scope::global();
            assert_eq!(sc(10.0), 15.0);
            {
                // A view with block zoom: both factors.
                let _inner = Scope::new(200);
                assert_eq!(sc(10.0), 30.0);
            }
            assert_eq!(sc(10.0), 15.0);
        }
        assert_eq!(sc(10.0), 10.0);
    }
}
