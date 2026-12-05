//! Shared helpers of the list views (processes, directory): dragging a column edge in the header and
//! deciding whether a cell text is cut off (then hovering shows it in full).

use eframe::egui::{self, CursorIcon, Id, Rect, Sense, pos2, vec2};

use super::zscale::sc;

/// Narrowest width of a resizable column in unzoomed points.
pub(crate) const MIN_COL: f32 = 40.0;

/// What the user did with a column edge in this frame.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct EdgeAction {
    /// Horizontal drag distance of this frame in window points (zoomed).
    pub delta: f32,
    /// Double click: back to the standard width.
    pub reset: bool,
}

/// The grab area of the column edge at `x` in the header `head`. Register it after the header cells so
/// that it lies on top of them. Shows the resize cursor while hovered or dragged.
pub(crate) fn edge(ui: &egui::Ui, id: Id, x: f32, head: Rect, enabled: bool) -> EdgeAction {
    if !enabled {
        return EdgeAction::default();
    }
    let r = Rect::from_center_size(pos2(x, head.center().y), vec2(sc(8.0), head.height()));
    let resp = ui.interact(r, id, Sense::click_and_drag());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    EdgeAction {
        delta: if resp.dragged() {
            resp.drag_delta().x
        } else {
            0.0
        },
        reset: resp.double_clicked(),
    }
}

/// New width (unzoomed) of a column after dragging by `delta` points: not narrower than [`MIN_COL`] and
/// not wider than what `slack` (the space the flexible columns can give up) allows.
pub(crate) fn resized(cur: f32, delta: f32, slack: f32) -> f32 {
    let max = (cur + slack).max(MIN_COL);
    (cur + delta).clamp(MIN_COL, max)
}

/// A cell text of `text_w` points does not fit into `avail` points: the cell gets a tooltip.
pub(crate) fn is_cut(text_w: f32, avail: f32) -> bool {
    text_w > avail + 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_is_bounded() {
        assert_eq!(resized(100.0, 20.0, 50.0), 120.0);
        assert_eq!(resized(100.0, 80.0, 50.0), 150.0);
        assert_eq!(resized(100.0, -90.0, 50.0), MIN_COL);
        // No room left: the column cannot grow, but may shrink.
        assert_eq!(resized(100.0, 10.0, 0.0), 100.0);
        assert_eq!(resized(100.0, -10.0, 0.0), 90.0);
        // Below the minimum already (tiny block): never negative slack surprises.
        assert_eq!(resized(30.0, 5.0, -20.0), MIN_COL);
    }

    #[test]
    fn cut_text_is_detected() {
        assert!(is_cut(120.0, 100.0));
        assert!(!is_cut(100.0, 100.0));
        assert!(!is_cut(100.3, 100.0));
        assert!(!is_cut(0.0, 0.0));
    }
}
