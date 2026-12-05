//! The colours of the user interface: the resolved app design (`window.app_theme`
//! plus the accent override `window.accent_color`), process-wide.
//!
//! Every surface, text and line of the UI takes its colour from here; the terminal colours
//! come from the terminal colour scheme instead. The UI is drawn from one thread and every
//! window uses the same design, so one set of atomics is enough (no lock, no allocation).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use eframe::egui::Color32;
pub(crate) use tangram_config::AppColor;
use tangram_config::{AppPalette, Rgba};

static VALUES: [AtomicU32; AppColor::COUNT] = [const { AtomicU32::new(0) }; AppColor::COUNT];
static READY: AtomicBool = AtomicBool::new(false);
static DARK: AtomicBool = AtomicBool::new(true);

/// `Rgba` (not premultiplied) as egui colour.
pub(crate) fn to_color32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

/// An opaque config colour (terminal colour scheme) as egui colour.
pub(crate) fn rgb(c: tangram_config::Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

fn pack(c: Color32) -> u32 {
    u32::from_le_bytes(c.to_array())
}

fn unpack(v: u32) -> Color32 {
    let [r, g, b, a] = v.to_le_bytes();
    Color32::from_rgba_premultiplied(r, g, b, a)
}

/// Makes `p` the colours of the UI. Returns `true` if anything changed.
pub(crate) fn install(p: &AppPalette) -> bool {
    let mut changed = !READY.swap(true, Ordering::Relaxed);
    for (slot, v) in VALUES.iter().zip(p.values()) {
        let new = pack(to_color32(*v));
        changed |= slot.swap(new, Ordering::Relaxed) != new;
    }
    changed |= DARK.swap(p.is_dark(), Ordering::Relaxed) != p.is_dark();
    changed
}

fn ensure() {
    if !READY.load(Ordering::Relaxed) {
        install(&AppPalette::default());
    }
}

/// The current value of a colour.
pub(crate) fn color(t: AppColor) -> Color32 {
    ensure();
    unpack(VALUES[t as usize].load(Ordering::Relaxed))
}

/// Dark design (light text on dark surfaces)?
pub(crate) fn is_dark() -> bool {
    ensure();
    DARK.load(Ordering::Relaxed)
}

/// A colour of the palette where a colour constant is expected: converts into its current
/// value at the moment it is used (`Stroke::new(1.0, BORDER)`, `.fill(BG)`); `.c()` gives the
/// [`Color32`] directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tok(pub AppColor);

impl Tok {
    /// The current value.
    pub(crate) fn c(self) -> Color32 {
        color(self.0)
    }
}

impl From<Tok> for Color32 {
    fn from(t: Tok) -> Self {
        t.c()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trip_keeps_premultiplied_alpha() {
        for c in [
            Color32::from_rgb(1, 2, 3),
            Color32::from_black_alpha(140),
            Color32::from_rgba_unmultiplied(0xF5, 0x8A, 0x2A, 0x50),
        ] {
            assert_eq!(unpack(pack(c)), c);
        }
    }

    #[test]
    fn default_is_tangram_dark() {
        // Before anything is installed the colours are those of "Tangram Dunkel".
        assert_eq!(
            color(AppColor::WindowBg),
            Color32::from_rgb(0x20, 0x20, 0x20)
        );
        assert!(is_dark());
    }
}
