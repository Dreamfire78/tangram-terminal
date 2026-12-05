//! The window frame of a session window without system title bar: the tab bar is
//! the title bar, and the edges of the window resize it.
//!
//! The windows are undecorated winit windows: winit keeps the caption and sizing styles
//! (`WS_CAPTION | WS_THICKFRAME`) for those on Windows, so Aero Snap, Win+arrow keys,
//! minimize/maximize animations and the taskbar work as for any window, while its
//! `WM_NCCALCSIZE` makes the whole window the client area (and a maximized window exactly the
//! work area of its monitor, the taskbar stays free). What winit leaves open:
//!
//! - resizing at the edges: on Windows the window guard (winguard.rs) answers `WM_NCHITTEST`
//!   with the edge codes ([`edge_at`] decides), so Windows draws the cursor and runs the sizing
//!   loop itself; elsewhere [`resize_handles`] starts the resize via the viewport;
//! - moving: dragging the free part of the tab bar starts the system move loop
//!   (`ViewportCommand::StartDrag`, tabbar.rs);
//! - rounded corners on Windows 11 (winguard.rs asks DWM for them).

/// Width of the zone at the window edges that resizes the window (points, like Windows'
/// invisible sizing border).
pub(crate) const RESIZE_BORDER: f32 = 6.0;
/// Length of the corner zones along each edge (points): corners are easier to grab than the
/// border width alone.
pub(crate) const RESIZE_CORNER: f32 = 16.0;

/// An edge or corner of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// The edge zone at `(x, y)` in a window of `w`×`h` (all in the same unit, origin top left);
/// `border` is the width of the zones, `corner` the length of the corner zones along an edge.
/// `None` inside the window or outside of it.
pub(crate) fn edge_at(x: f32, y: f32, w: f32, h: f32, border: f32, corner: f32) -> Option<Edge> {
    if !(x >= 0.0 && y >= 0.0 && x < w && y < h) || border <= 0.0 {
        return None;
    }
    // Very small windows: the zones must not cover all of it.
    let border = border.min(w / 4.0).min(h / 4.0);
    let corner = corner.min(w / 3.0).min(h / 3.0).max(border);
    let (left, right) = (x < border, x >= w - border);
    let (top, bottom) = (y < border, y >= h - border);
    let (near_left, near_right) = (x < corner, x >= w - corner);
    let (near_top, near_bottom) = (y < corner, y >= h - corner);
    Some(if (top && near_left) || (left && near_top) {
        Edge::TopLeft
    } else if (top && near_right) || (right && near_top) {
        Edge::TopRight
    } else if (bottom && near_left) || (left && near_bottom) {
        Edge::BottomLeft
    } else if (bottom && near_right) || (right && near_bottom) {
        Edge::BottomRight
    } else if left {
        Edge::Left
    } else if right {
        Edge::Right
    } else if top {
        Edge::Top
    } else if bottom {
        Edge::Bottom
    } else {
        return None;
    })
}

/// The `WM_NCHITTEST` code of an edge (HTLEFT … HTBOTTOMRIGHT).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn hit_code(e: Edge) -> isize {
    match e {
        Edge::Left => 10,
        Edge::Right => 11,
        Edge::Top => 12,
        Edge::TopLeft => 13,
        Edge::TopRight => 14,
        Edge::Bottom => 15,
        Edge::BottomLeft => 16,
        Edge::BottomRight => 17,
    }
}

/// Resizing at the window edges where the system does not do it for us (not Windows: there
/// the window guard answers `WM_NCHITTEST`). Sets the resize cursor over an edge and starts
/// the system resize on a press. Untested on Linux (M9).
#[cfg(not(windows))]
pub(crate) fn resize_handles(ctx: &eframe::egui::Context, full: eframe::egui::Rect) {
    use eframe::egui::{CursorIcon, ResizeDirection, ViewportCommand};

    let (maximized, fullscreen) = ctx.input(|i| {
        let v = i.viewport();
        (v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false))
    });
    if maximized || fullscreen {
        return;
    }
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let Some(edge) = edge_at(
        p.x - full.min.x,
        p.y - full.min.y,
        full.width(),
        full.height(),
        RESIZE_BORDER,
        RESIZE_CORNER,
    ) else {
        return;
    };
    let (cursor, dir) = match edge {
        Edge::Left => (CursorIcon::ResizeWest, ResizeDirection::West),
        Edge::Right => (CursorIcon::ResizeEast, ResizeDirection::East),
        Edge::Top => (CursorIcon::ResizeNorth, ResizeDirection::North),
        Edge::Bottom => (CursorIcon::ResizeSouth, ResizeDirection::South),
        Edge::TopLeft => (CursorIcon::ResizeNorthWest, ResizeDirection::NorthWest),
        Edge::TopRight => (CursorIcon::ResizeNorthEast, ResizeDirection::NorthEast),
        Edge::BottomLeft => (CursorIcon::ResizeSouthWest, ResizeDirection::SouthWest),
        Edge::BottomRight => (CursorIcon::ResizeSouthEast, ResizeDirection::SouthEast),
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

#[cfg(windows)]
pub(crate) fn resize_handles(_ctx: &eframe::egui::Context, _full: eframe::egui::Rect) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> Option<Edge> {
        edge_at(x, y, 800.0, 600.0, 6.0, 16.0)
    }

    #[test]
    fn edges_and_corners() {
        assert_eq!(at(400.0, 300.0), None);
        assert_eq!(at(0.0, 300.0), Some(Edge::Left));
        assert_eq!(at(5.9, 300.0), Some(Edge::Left));
        assert_eq!(at(6.0, 300.0), None);
        assert_eq!(at(799.0, 300.0), Some(Edge::Right));
        assert_eq!(at(794.0, 300.0), Some(Edge::Right));
        assert_eq!(at(793.9, 300.0), None);
        assert_eq!(at(400.0, 0.0), Some(Edge::Top));
        assert_eq!(at(400.0, 599.0), Some(Edge::Bottom));
        // Corners reach 16 along each edge.
        assert_eq!(at(0.0, 0.0), Some(Edge::TopLeft));
        assert_eq!(at(15.0, 2.0), Some(Edge::TopLeft));
        assert_eq!(at(2.0, 15.0), Some(Edge::TopLeft));
        assert_eq!(at(16.0, 2.0), Some(Edge::Top));
        assert_eq!(at(790.0, 3.0), Some(Edge::TopRight));
        assert_eq!(at(797.0, 10.0), Some(Edge::TopRight));
        assert_eq!(at(3.0, 590.0), Some(Edge::BottomLeft));
        assert_eq!(at(799.0, 599.0), Some(Edge::BottomRight));
        assert_eq!(at(785.0, 597.0), Some(Edge::BottomRight));
    }

    #[test]
    fn outside_and_degenerate_windows() {
        assert_eq!(at(-1.0, 300.0), None);
        assert_eq!(at(800.0, 300.0), None);
        assert_eq!(at(400.0, 600.0), None);
        assert_eq!(at(f32::NAN, 1.0), None);
        assert_eq!(edge_at(1.0, 1.0, 0.0, 0.0, 6.0, 16.0), None);
        assert_eq!(edge_at(1.0, 1.0, 800.0, 600.0, 0.0, 16.0), None);
        // A tiny window keeps a middle that is not an edge.
        assert_eq!(edge_at(10.0, 10.0, 20.0, 20.0, 6.0, 16.0), None);
        assert_eq!(edge_at(1.0, 10.0, 20.0, 20.0, 6.0, 16.0), Some(Edge::Left));
    }

    #[test]
    fn hit_codes() {
        assert_eq!(hit_code(Edge::Left), 10);
        assert_eq!(hit_code(Edge::BottomRight), 17);
    }
}
