//! Dragging a block or tab out of a window that is not in front.
//!
//! On Windows a press into an inactive window activates it and brings it to the front before the
//! program sees the press (`WM_MOUSEACTIVATE`, answered by `DefWindowProc` with `MA_ACTIVATE`).
//! Where windows overlap, a block dragged from the back window towards the front one then came to
//! lie under the source window: the target was hidden, and the drop went to the source window.
//!
//! So, like the Explorer and tear-off tabs elsewhere, a press on a *drag source* (a block header
//! or a tab) of an inactive window does not activate it (`MA_NOACTIVATE`, answered by the window
//! procedure in `winguard.rs` with [`no_activate_at`]): the windows stay as they are while the
//! block is dragged, and the drop goes to the window the pointer is visibly over. A release
//! without a drag (a click) activates the window then (`window.rs`), as does a drop into it
//! (`dnd.rs`). Presses anywhere else activate at once, as before.
//!
//! Each window publishes its drag sources every frame ([`note`] while drawing, [`publish`] at the
//! end of its frame) in physical screen pixels, together with its client area: the window
//! procedure knows only the window handle, the frames only egui's viewports, and the client area
//! on the screen is what both see. [`retain`] drops windows that are gone.
//!
//! Elsewhere (X11 window managers raise on press, Wayland tells no positions) nothing changes:
//! [`press_raises`] is always true there.

use std::cell::RefCell;
use std::sync::Mutex;

use eframe::egui::{Pos2, Rect};

/// Tolerance when matching a window's client area against a published one (pixels; points times
/// scale are rounded differently by egui and the system).
const MATCH_PX: f32 = 2.0;

/// Drag sources of one window (physical screen pixels).
#[derive(Debug, Clone, PartialEq)]
struct Region {
    window: u64,
    client: Rect,
    sources: Vec<Rect>,
}

/// All windows' drag sources (written by the frames, read by the window procedure).
static REGIONS: Mutex<Vec<Region>> = Mutex::new(Vec::new());

thread_local! {
    /// Drag sources noted in the window being drawn (window points).
    static NOTED: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}

/// Notes a drag source of the window being drawn (window points).
pub(crate) fn note(rect: Rect) {
    if rect.is_positive() {
        NOTED.with(|n| n.borrow_mut().push(rect));
    }
}

/// End of a window's frame: its drag sources noted with [`note`] and `more` (window points) are
/// published for the window whose client area is `screen` (points; `None`: position unknown) at
/// `ppp` pixels per point.
pub(crate) fn publish(window: u64, screen: Option<Rect>, ppp: f32, more: &[Rect]) {
    let noted = NOTED.with(|n| std::mem::take(&mut *n.borrow_mut()));
    let region = screen.filter(|_| ppp > 0.0).map(|s| {
        let to_px = |r: Rect| Rect::from_min_max(px(s.min, r.min, ppp), px(s.min, r.max, ppp));
        Region {
            window,
            client: Rect::from_min_max(
                (s.min.to_vec2() * ppp).to_pos2(),
                (s.max.to_vec2() * ppp).to_pos2(),
            ),
            sources: noted
                .into_iter()
                .chain(more.iter().copied())
                .map(to_px)
                .collect(),
        }
    });
    let Ok(mut all) = REGIONS.lock() else {
        return;
    };
    all.retain(|r| r.window != window);
    all.extend(region);
}

/// Keeps only the drag sources of the windows in `windows` (the others are gone).
pub(crate) fn retain(windows: &[u64]) {
    if let Ok(mut all) = REGIONS.lock() {
        all.retain(|r| windows.contains(&r.window));
    }
}

/// Window point `p` of a window at `origin` (points) in screen pixels.
fn px(origin: Pos2, p: Pos2, ppp: f32) -> Pos2 {
    ((origin.to_vec2() + p.to_vec2()) * ppp).to_pos2()
}

/// Whether a press at `cursor` into the window with client area `client` (both physical screen
/// pixels) is on a drag source of that window.
fn on_drag_source(regions: &[Region], client: Rect, cursor: Pos2) -> bool {
    let same = |a: Rect| {
        (a.min - client.min).abs().max_elem() <= MATCH_PX
            && (a.max - client.max).abs().max_elem() <= MATCH_PX
    };
    regions
        .iter()
        .filter(|r| same(r.client))
        .any(|r| r.sources.iter().any(|s| s.contains(cursor)))
}

/// The window procedure: a left press at `cursor` into the inactive window with client area
/// `client` (physical screen pixels) is on a drag source and must not activate the window. False
/// while the frames hold the list (the press then activates as usual).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn no_activate_at(client: Rect, cursor: Pos2) -> bool {
    REGIONS
        .try_lock()
        .is_ok_and(|all| on_drag_source(&all, client, cursor))
}

/// Whether a press into a window brought it to the front, judged by its keyboard focus right
/// after the press: on Windows a press on a drag source of an inactive window leaves it where it
/// is (and without the focus). Elsewhere the press is taken to raise the window as before.
pub(crate) fn press_raises(focused: bool) -> bool {
    !cfg!(windows) || focused
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    fn region(window: u64, client: Rect, sources: Vec<Rect>) -> Region {
        Region {
            window,
            client,
            sources,
        }
    }

    #[test]
    fn a_press_on_a_drag_source_of_the_window_does_not_activate() {
        let client = Rect::from_min_size(pos2(100.0, 100.0), vec2(800.0, 600.0));
        let header = Rect::from_min_size(pos2(110.0, 140.0), vec2(300.0, 24.0));
        let regions = [region(1, client, vec![header])];
        assert!(on_drag_source(&regions, client, pos2(200.0, 150.0)));
        // Below the header: the block's content activates as usual.
        assert!(!on_drag_source(&regions, client, pos2(200.0, 300.0)));
    }

    #[test]
    fn only_the_drag_sources_of_the_pressed_window_count() {
        let front = Rect::from_min_size(pos2(500.0, 300.0), vec2(800.0, 600.0));
        let back = Rect::from_min_size(pos2(100.0, 100.0), vec2(800.0, 600.0));
        // The front window's tab lies where the back window is pressed (another window).
        let tab = Rect::from_min_size(pos2(510.0, 300.0), vec2(120.0, 30.0));
        let regions = [region(2, front, vec![tab])];
        assert!(!on_drag_source(&regions, back, pos2(520.0, 310.0)));
        assert!(on_drag_source(&regions, front, pos2(520.0, 310.0)));
    }

    #[test]
    fn client_areas_match_within_rounding() {
        let published = Rect::from_min_size(pos2(100.4, 99.6), vec2(800.0, 600.6));
        let real = Rect::from_min_size(pos2(101.0, 100.0), vec2(799.0, 600.0));
        let header = Rect::from_min_size(pos2(110.0, 140.0), vec2(300.0, 24.0));
        let regions = [region(1, published, vec![header])];
        assert!(on_drag_source(&regions, real, pos2(200.0, 150.0)));
        let moved = real.translate(vec2(5.0, 0.0));
        assert!(!on_drag_source(&regions, moved, pos2(200.0, 150.0)));
    }

    #[test]
    fn sources_are_published_in_screen_pixels_and_replaced_per_window() {
        // A window id of its own: the list is shared by all tests of the process.
        let id = 0xD5A6_0349;
        let screen = Rect::from_min_size(pos2(50.0, 40.0), vec2(400.0, 300.0));
        note(Rect::from_min_size(pos2(10.0, 30.0), vec2(100.0, 12.0)));
        note(Rect::NOTHING);
        publish(id, Some(screen), 1.5, &[]);
        let client = Rect::from_min_size(pos2(75.0, 60.0), vec2(600.0, 450.0));
        // Header at (60..160, 70..82) points = (90..240, 105..123) pixels.
        assert!(no_activate_at(client, pos2(100.0, 110.0)));
        assert!(!no_activate_at(client, pos2(100.0, 130.0)));
        // The next frame without the header (e.g. the block closed).
        let tab = Rect::from_min_size(pos2(0.0, 0.0), vec2(50.0, 20.0));
        publish(id, Some(screen), 1.5, &[tab]);
        assert!(!no_activate_at(client, pos2(100.0, 110.0)));
        assert!(no_activate_at(client, pos2(80.0, 65.0)));
        retain(&[]);
        assert!(!no_activate_at(client, pos2(80.0, 65.0)));
    }

    #[test]
    fn a_window_without_position_publishes_nothing() {
        let id = 0xD5A6_0350;
        note(Rect::from_min_size(pos2(10.0, 30.0), vec2(100.0, 12.0)));
        publish(id, None, 1.0, &[]);
        let all = REGIONS.lock().map(|a| a.clone()).unwrap_or_default();
        assert!(all.iter().all(|r| r.window != id));
        // The noted header went with that frame: the next window does not inherit it.
        assert!(NOTED.with(|n| n.borrow().is_empty()));
    }

    #[test]
    fn presses_raise_the_window_except_where_windows_says_otherwise() {
        assert!(press_raises(true));
        assert_eq!(press_raises(false), !cfg!(windows));
    }
}
