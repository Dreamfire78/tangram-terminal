//! The program's logo: a large Tangram triangle as ">" (teal) and the parallelogram as "_" (yellow) on a dark,
//! rounded tile. The geometry is that of `assets/logo/tangram-logo.svg`; the window icon is the checked-in
//! 64 px raster of the same logo.

use std::sync::Arc;

use eframe::egui::{self, Color32, IconData, Pos2, Rect, Shape, Stroke, pos2};

const TILE: Color32 = Color32::from_rgb(0x12, 0x16, 0x1c);
const TEAL: Color32 = Color32::from_rgb(0x2e, 0xc4, 0xb6);
const YELLOW: Color32 = Color32::from_rgb(0xf4, 0xb9, 0x42);

/// Side of the logo's coordinate system (the SVG's viewBox).
const BOX: f32 = 160.0;
/// Corner radius of the tile in that system.
const RADIUS: f32 = 32.0;
/// The two polygons in that system.
const TRIANGLE: [(f32, f32); 3] = [(15.2, 32.0), (63.2, 80.0), (15.2, 128.0)];
const PARALLELOGRAM: [(f32, f32); 4] =
    [(96.8, 104.0), (144.8, 104.0), (120.8, 128.0), (72.8, 128.0)];

/// Paints the logo into `rect` (a square; sharp at any scale, drawn from the polygons).
pub(crate) fn paint(painter: &egui::Painter, rect: Rect) {
    let k = rect.width().min(rect.height()) / BOX;
    let at = |(x, y): (f32, f32)| -> Pos2 { pos2(rect.min.x + x * k, rect.min.y + y * k) };
    painter.rect_filled(rect, RADIUS * k, TILE);
    painter.add(Shape::convex_polygon(
        TRIANGLE.map(at).to_vec(),
        TEAL,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        PARALLELOGRAM.map(at).to_vec(),
        YELLOW,
        Stroke::NONE,
    ));
}

/// The icon of the program's windows (title bar, taskbar, Alt+Tab); `None` if the embedded raster cannot be read.
pub(crate) fn window_icon() -> Option<Arc<IconData>> {
    static ICON: std::sync::OnceLock<Option<Arc<IconData>>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../assets/logo/tangram-64.png");
        let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
        let img = img.into_rgba8();
        Some(Arc::new(IconData {
            width: img.width(),
            height: img.height(),
            rgba: img.into_raw(),
        }))
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_icon_decodes() {
        let icon = window_icon().expect("embedded icon");
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        // Corner transparent, a point of the tile opaque.
        assert_eq!(icon.rgba[3], 0);
        let mid = (32 * 64 + 56) * 4;
        assert_eq!(icon.rgba[mid + 3], 255);
    }
}
