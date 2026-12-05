//! Block zoom of the drawn views: a scale for the frame of one block, set while the view paints.
//!
//! The directory, log and connections views draw with fixed point sizes. While one of them paints,
//! a [`Scope`] holds the factor of its block zoom; [`ui::font`](super::ui::font) and [`sc`] multiply sizes with it, so fonts, row
//! heights and gaps follow the zoom together. Outside a scope the factor is 1 (popups, settings, other views).

use std::cell::Cell;

use eframe::egui::{FontFamily, FontId};

thread_local! {
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
}

/// The factor in effect.
pub(crate) fn get() -> f32 {
    SCALE.with(Cell::get)
}

/// A size in points scaled by the block zoom.
pub(crate) fn sc(x: f32) -> f32 {
    x * get()
}

/// A monospace font scaled by the block zoom.
pub(crate) fn mono(size: f32) -> FontId {
    FontId::new(sc(size), FontFamily::Monospace)
}

/// Sets the factor for the lifetime of the value (restores the previous one on drop).
pub(crate) struct Scope(f32);

impl Scope {
    /// `percent`: the block zoom (100 = 1.0).
    pub fn new(percent: u16) -> Self {
        Self(SCALE.with(|c| c.replace(crate::zoom::factor(percent))))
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
}
