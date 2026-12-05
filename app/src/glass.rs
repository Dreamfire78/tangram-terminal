//! Translucent window background.
//!
//! Only with `window.transparent` switched on at program start (default off, read once:
//! [`init`], [`enabled`]): then on Windows every window draws into a DirectComposition swap
//! chain with premultiplied alpha (gpu.rs, window.rs, winguard.rs), so what is painted with
//! alpha < 1 lets the desktop shine through. Without it the windows are plain opaque windows
//! and the opacity stays at 100 %. The setting `window.background_opacity` scales only the large background surfaces:
//! the window base (gaps), title, side and status bar, block headers and the terminal
//! background, and the parts of the settings tab ([`tile`]). Text, symbols, chips,
//! selection, cursor and widgets stay opaque.
//!
//! The surfaces lie side by side, never on top of each other: the window base is painted with
//! holes where the bars, blocks and the settings page are ([`base_shape`]), otherwise the
//! opacity of the base and of the surface above it would add up (40 % + 40 % = 64 %). The rows
//! of the settings page are the exception: they lie on its translucent content area.
//!
//! Optionally the Windows Acrylic backdrop (`window.background_blur`) blurs the desktop behind a
//! translucent window (winguard.rs). At 100 % opacity nothing changes against the opaque path:
//! the base is one opaque rectangle as before and no backdrop is set.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui::{Color32, Pos2, Rect, Shape, epaint::Mesh, pos2, vec2};

/// Background opacity in percent (100 = opaque).
static OPACITY: AtomicU32 = AtomicU32::new(100);
/// Opacity shown while the settings slider is moved, before the file has it.
#[derive(Debug, Clone, Copy)]
struct Preview {
    percent: u32,
    /// Last update.
    at: Instant,
    /// The slider is still held (it renews the preview every frame).
    held: bool,
}

static PREVIEW: Mutex<Option<Preview>> = Mutex::new(None);
/// How long a preview outlives its last update: the file is written and read back by then;
/// a held slider renews it (and asks for frames, see settings/window.rs).
pub(crate) const PREVIEW_FOR: Duration = Duration::from_secs(1);

/// Shows `percent` at once, before the setting is written (the settings slider); `held`
/// while the slider is dragged.
pub(crate) fn preview(percent: u32, held: bool) {
    if let Ok(mut p) = PREVIEW.lock() {
        *p = Some(Preview {
            percent: percent.min(100),
            at: Instant::now(),
            held,
        });
    }
}

/// The opacity of a slider that is being dragged (settings: its field shows it).
pub(crate) fn held_preview() -> Option<u32> {
    match *PREVIEW.lock().ok()? {
        Some(p) if p.held && p.at.elapsed() < PREVIEW_FOR => Some(p.percent),
        _ => None,
    }
}

/// The opacity to show: a fresh preview (held, or not yet in the settings), or the setting.
fn shown_opacity(setting: u32) -> u32 {
    let Ok(mut p) = PREVIEW.lock() else {
        return setting;
    };
    match *p {
        Some(v) if v.at.elapsed() < PREVIEW_FOR && (v.held || v.percent != setting) => v.percent,
        _ => {
            *p = None;
            setting
        }
    }
}

/// Can this system show a translucent window? (Windows: DirectComposition, Windows 8.1+.)
pub(crate) fn supported() -> bool {
    cfg!(windows)
}

/// `window.transparent` as it was at program start. Set once in `main` before the
/// first window; later changes of the setting take effect after a restart only.
static ENABLED_AT_START: OnceLock<bool> = OnceLock::new();

/// Fixes the transparency of this run (`window.transparent` at start). Only the first call
/// counts.
pub(crate) fn init(transparent: bool) {
    let _ = ENABLED_AT_START.set(transparent);
}

/// The transparency of this run if `window.transparent` were `setting` at start.
fn enabled_for(setting: bool) -> bool {
    supported() && setting
}

/// Are windows of this run translucent-capable (transparent windows, composition swap chain)?
/// Off by default: plain opaque windows.
pub(crate) fn enabled() -> bool {
    enabled_for(ENABLED_AT_START.get().copied().unwrap_or(false))
}

/// Does `window.transparent = setting` differ from what this run uses (restart needed)?
pub(crate) fn needs_restart(setting: bool) -> bool {
    restart_needed(enabled(), setting)
}

/// Would `window.transparent = setting` change a run that uses `running` transparency?
fn restart_needed(running: bool, setting: bool) -> bool {
    enabled_for(setting) != running
}

/// Can this system blur the desktop behind a window (Acrylic, Windows 11 22H2, build 22621)?
pub(crate) fn blur_supported() -> bool {
    imp::blur_supported()
}

/// Why the blur switch is disabled, if it is (for the settings page).
pub(crate) fn blur_unavailable_reason() -> Option<tangram_i18n::Text> {
    if !supported() {
        Some(tangram_i18n::t::fonts::glass_windows_only())
    } else if !blur_supported() {
        Some(tangram_i18n::t::fonts::glass_needs_22h2())
    } else {
        None
    }
}

/// Takes over the settings (every frame; cheap): opacity and the Acrylic backdrop of all
/// windows. Without transparency in this run ([`enabled`]) always opaque, no backdrop. The
/// backdrop is only set while the window is translucent – behind an opaque window it would be
/// invisible work for DWM.
pub(crate) fn apply(opacity_percent: u32, blur: bool) {
    let p = if enabled() {
        shown_opacity(opacity_percent.min(100))
    } else {
        100
    };
    OPACITY.store(p, Ordering::Relaxed);
    let base = crate::palette::color(tangram_config::AppColor::WindowBg);
    crate::winguard::set_glass(
        p >= 100,
        [base.r(), base.g(), base.b()],
        blur && p < 100 && blur_supported(),
    );
}

/// The background opacity (0.0..=1.0).
pub(crate) fn opacity() -> f32 {
    OPACITY.load(Ordering::Relaxed).min(100) as f32 / 100.0
}

/// Is the background translucent now?
pub(crate) fn translucent() -> bool {
    OPACITY.load(Ordering::Relaxed) < 100
}

/// A background colour with the background opacity (unchanged when opaque).
pub(crate) fn bg(c: Color32) -> Color32 {
    if translucent() {
        c.gamma_multiply(opacity())
    } else {
        c
    }
}

/// A surface painted over the window base (bar, block): the base leaves it out. All corners
/// have the same `radius` (points; 0 = square).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Hole {
    pub rect: Rect,
    pub radius: f32,
}

/// The window base: `full` in `color` with the background opacity. Opaque: one rectangle.
/// Translucent: everything but the holes (their rounded corners included), so
/// that no two translucent surfaces lie on top of each other.
pub(crate) fn base_shape(full: Rect, color: Color32, holes: &[Hole], ppp: f32) -> Shape {
    if !translucent() {
        return Shape::rect_filled(full, 0.0, color);
    }
    base_mesh(full, bg(color), holes, ppp)
}

/// The translucent window base: everything but the holes, in `color` as given.
fn base_mesh(full: Rect, color: Color32, holes: &[Hole], ppp: f32) -> Shape {
    let mut mesh = Mesh::default();
    let rects: Vec<Rect> = holes.iter().map(|h| h.rect).collect();
    for r in subtract(full, &rects) {
        mesh.add_colored_rect(r, color);
    }
    let feather = if ppp > 0.0 { 1.0 / ppp } else { 1.0 };
    for h in holes {
        let r = h.rect.intersect(full);
        let radius = h.radius.min(r.width() / 2.0).min(r.height() / 2.0);
        if r.is_positive() && radius > 0.0 && r == h.rect {
            corner_fills(&mut mesh, r, radius, feather, color);
        }
    }
    Shape::mesh(mesh)
}

/// Which corners of a [`tile`] are rounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Corners {
    None,
    Top,
    Bottom,
}

/// A translucent surface (settings tab) that lies flush against other tiles and the
/// window base: its straight edges are not feathered, so neighbours meet without a seam (with
/// egui's feathered edges both would cover the border pixel half, and two halves of 40 % give
/// 36 %, not 40 %). Rounded corners get a feathered arc mirroring [`corner_fills`] of the
/// base around a hole with the same radius. `color` is used as given (no opacity applied).
pub(crate) fn tile(rect: Rect, corners: Corners, radius: f32, color: Color32, ppp: f32) -> Shape {
    if !rect.is_positive() {
        return Shape::Noop;
    }
    let mut mesh = Mesh::default();
    let radius = radius
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0)
        .max(0.0);
    let rounded: &[usize] = match corners {
        _ if radius <= 0.0 => &[],
        Corners::None => &[],
        Corners::Top => &[0, 1],
        Corners::Bottom => &[2, 3],
    };
    let squares: Vec<Rect> = rounded
        .iter()
        .map(|&i| corner_square(rect, i, radius))
        .collect();
    for r in subtract(rect, &squares) {
        mesh.add_colored_rect(r, color);
    }
    let feather = if ppp > 0.0 { 1.0 / ppp } else { 1.0 };
    for &i in rounded {
        corner_disk(&mut mesh, rect, i, radius, feather, color);
    }
    Shape::mesh(mesh)
}

/// The corner square of side `radius` at corner `i` (0 left top, clockwise) of `r`.
fn corner_square(r: Rect, i: usize, radius: f32) -> Rect {
    let (corner, centre, _) = corner_geometry(r, i, radius);
    Rect::from_two_pos(corner, centre)
}

/// (corner point, circle centre, start angle of the quarter arc) of corner `i` (0 left top,
/// clockwise); y points down.
fn corner_geometry(r: Rect, i: usize, radius: f32) -> (Pos2, Pos2, f32) {
    use std::f32::consts::{FRAC_PI_2, PI};
    match i {
        0 => (r.left_top(), r.left_top() + vec2(radius, radius), PI),
        1 => (
            r.right_top(),
            r.right_top() + vec2(-radius, radius),
            PI + FRAC_PI_2,
        ),
        2 => (
            r.right_bottom(),
            r.right_bottom() - vec2(radius, radius),
            0.0,
        ),
        _ => (
            r.left_bottom(),
            r.left_bottom() + vec2(radius, -radius),
            FRAC_PI_2,
        ),
    }
}

/// The quarter disk of corner `i` inside the rounding: a fan from the circle centre whose arc
/// fades out over `feather` (the complement of [`corner_fills`]).
fn corner_disk(mesh: &mut Mesh, r: Rect, i: usize, radius: f32, feather: f32, color: Color32) {
    use std::f32::consts::FRAC_PI_2;
    let (_, centre, start) = corner_geometry(r, i, radius);
    let clear = Color32::TRANSPARENT;
    let half = feather / 2.0;
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(centre, color);
    for k in 0..=ARC_SEGMENTS {
        let t = start + FRAC_PI_2 * k as f32 / ARC_SEGMENTS as f32;
        let n = vec2(t.cos(), t.sin());
        let on_arc = centre + n * radius;
        let end = k == 0 || k == ARC_SEGMENTS;
        let (inner, outer): (Pos2, Pos2) = if end {
            (on_arc, on_arc)
        } else {
            (on_arc - n * half, on_arc + n * half)
        };
        mesh.colored_vertex(inner, color);
        mesh.colored_vertex(outer, clear);
    }
    for k in 0..ARC_SEGMENTS as u32 {
        let i0 = base + 1 + 2 * k;
        let o0 = i0 + 1;
        let i1 = i0 + 2;
        let o1 = i0 + 3;
        mesh.add_triangle(base, i0, i1);
        mesh.add_triangle(i0, o0, i1);
        mesh.add_triangle(i1, o0, o1);
    }
}

/// `full` without the `holes`, as rectangles that do not overlap (bands between the distinct
/// top/bottom edges; in each band the stretches no hole covers).
pub(crate) fn subtract(full: Rect, holes: &[Rect]) -> Vec<Rect> {
    if !full.is_positive() {
        return Vec::new();
    }
    let holes: Vec<Rect> = holes
        .iter()
        .map(|h| h.intersect(full))
        .filter(|h| h.is_positive())
        .collect();
    let mut ys = vec![full.min.y, full.max.y];
    for h in &holes {
        ys.push(h.min.y);
        ys.push(h.max.y);
    }
    ys.sort_by(f32::total_cmp);
    ys.dedup();
    let mut out = Vec::new();
    for w in ys.windows(2) {
        let (y0, y1) = (w[0], w[1]);
        if y1 <= y0 {
            continue;
        }
        let mut spans: Vec<(f32, f32)> = holes
            .iter()
            .filter(|h| h.min.y <= y0 && h.max.y >= y1)
            .map(|h| (h.min.x, h.max.x))
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut x = full.min.x;
        for (a, b) in spans {
            if a > x {
                out.push(Rect::from_min_max(pos2(x, y0), pos2(a, y1)));
            }
            x = x.max(b);
        }
        if full.max.x > x {
            out.push(Rect::from_min_max(pos2(x, y0), pos2(full.max.x, y1)));
        }
    }
    out
}

/// Segments of one rounded corner (a quarter circle).
const ARC_SEGMENTS: usize = 8;

/// The four corners of `r` outside its rounding: fans from the corner point to the arc. The
/// arc gets a feathered edge mirroring the one egui gives the rounded surface, so that the
/// coverage of both adds up to one.
fn corner_fills(mesh: &mut Mesh, r: Rect, radius: f32, feather: f32, color: Color32) {
    use std::f32::consts::{FRAC_PI_2, PI};
    // (corner point, circle centre, start angle); y points down.
    let corners = [
        (r.left_top(), r.left_top() + vec2(radius, radius), PI),
        (
            r.right_top(),
            r.right_top() + vec2(-radius, radius),
            PI + FRAC_PI_2,
        ),
        (
            r.right_bottom(),
            r.right_bottom() - vec2(radius, radius),
            0.0,
        ),
        (
            r.left_bottom(),
            r.left_bottom() + vec2(radius, -radius),
            FRAC_PI_2,
        ),
    ];
    let clear = Color32::TRANSPARENT;
    let half = feather / 2.0;
    for (corner, centre, start) in corners {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(corner, color);
        for i in 0..=ARC_SEGMENTS {
            let t = start + FRAC_PI_2 * i as f32 / ARC_SEGMENTS as f32;
            let n = vec2(t.cos(), t.sin());
            let on_arc = centre + n * radius;
            // The ends meet the straight edges, which are not feathered here.
            let end = i == 0 || i == ARC_SEGMENTS;
            let (outer, inner): (Pos2, Pos2) = if end {
                (on_arc, on_arc)
            } else {
                (on_arc + n * half, on_arc - n * half)
            };
            mesh.colored_vertex(outer, color);
            mesh.colored_vertex(inner, clear);
        }
        for i in 0..ARC_SEGMENTS as u32 {
            let o0 = base + 1 + 2 * i;
            let i0 = o0 + 1;
            let o1 = o0 + 2;
            let i1 = o0 + 3;
            mesh.add_triangle(base, o0, o1);
            mesh.add_triangle(o0, i0, o1);
            mesh.add_triangle(o1, i0, i1);
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::OnceLock;

    /// First Windows build with `DWMWA_SYSTEMBACKDROP_TYPE` (Windows 11 22H2).
    const BACKDROP_BUILD: u32 = 22_621;

    pub(super) fn blur_supported() -> bool {
        static OK: OnceLock<bool> = OnceLock::new();
        *OK.get_or_init(|| build().is_some_and(|b| b >= BACKDROP_BUILD))
    }

    /// The Windows build number (`CurrentBuildNumber` in the registry; `GetVersionEx` reports
    /// what the manifest allows, not the real version).
    fn build() -> Option<u32> {
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
        };
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let sub = wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
        let name = wide("CurrentBuildNumber");
        let mut buf = [0u16; 32];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: `sub` and `name` are NUL-terminated; `buf` has `size` writable bytes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                sub.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().parse().ok()
    }

    #[cfg(test)]
    pub(super) fn build_for_test() -> Option<u32> {
        build()
    }
}

#[cfg(not(windows))]
mod imp {
    // Linux (M9): a compositor with an alpha visual / Wayland could do it; not yet.
    pub(super) fn blur_supported() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }

    fn area(rs: &[Rect]) -> f32 {
        rs.iter().map(|r| r.area()).sum()
    }

    /// No two rectangles overlap.
    fn disjoint(rs: &[Rect]) -> bool {
        rs.iter()
            .enumerate()
            .all(|(i, a)| rs[i + 1..].iter().all(|b| !a.intersect(*b).is_positive()))
    }

    #[test]
    fn subtract_leaves_out_the_holes_exactly() {
        let full = rect(0.0, 0.0, 100.0, 80.0);
        // Title bar, status bar, side bar and two blocks with gaps between them.
        let holes = [
            rect(0.0, 0.0, 100.0, 10.0),
            rect(0.0, 74.0, 100.0, 80.0),
            rect(80.0, 10.0, 100.0, 74.0),
            rect(4.0, 14.0, 38.0, 70.0),
            rect(42.0, 14.0, 76.0, 70.0),
        ];
        let rest = subtract(full, &holes);
        assert!(disjoint(&rest));
        assert!((area(&rest) + area(&holes) - full.area()).abs() < 1e-3);
        for r in &rest {
            assert!(full.contains_rect(*r));
            assert!(holes.iter().all(|h| !h.intersect(*r).is_positive()));
        }
    }

    /// Area of the triangles of a mesh shape (no feather: all vertices count).
    fn mesh_area(shape: &Shape) -> f32 {
        let Shape::Mesh(m) = shape else {
            return 0.0;
        };
        m.indices
            .chunks(3)
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|k| m.vertices[t[k] as usize].pos);
                ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0
            })
            .sum()
    }

    #[test]
    fn tiles_cover_their_rect_minus_the_rounding() {
        let r = rect(10.0, 20.0, 110.0, 70.0);
        let c = Color32::from_rgba_premultiplied(40, 40, 40, 102);
        // Practically no feather: the mesh is the exact shape.
        let ppp = 1e6;
        let square = tile(r, Corners::None, 6.0, c, ppp);
        assert!((mesh_area(&square) - r.area()).abs() < 1e-2);
        if let Shape::Mesh(m) = &square {
            assert_eq!(m.vertices.len(), 4, "one quad, no feathered edge");
        }
        // A rounded corner leaves out the square minus the quarter polygon of the arc.
        let n = ARC_SEGMENTS as f32;
        let quarter = n * 36.0 / 2.0 * (std::f32::consts::FRAC_PI_2 / n).sin();
        let cut = 36.0 - quarter;
        for corners in [Corners::Top, Corners::Bottom] {
            let t = tile(r, corners, 6.0, c, ppp);
            assert!((mesh_area(&t) - (r.area() - 2.0 * cut)).abs() < 1e-2);
        }
        // Radius 0 and empty rects.
        assert!((mesh_area(&tile(r, Corners::Top, 0.0, c, ppp)) - r.area()).abs() < 1e-2);
        assert_eq!(
            tile(rect(0.0, 0.0, 0.0, 5.0), Corners::Top, 6.0, c, ppp),
            Shape::Noop
        );
    }

    #[test]
    fn tile_corners_mirror_the_base_around_a_hole() {
        // Base around a rounded hole plus the tiles in the hole cover the window once.
        let full = rect(0.0, 0.0, 200.0, 120.0);
        let hole = rect(20.0, 20.0, 180.0, 100.0);
        let c = Color32::from_rgba_premultiplied(10, 10, 10, 102);
        let ppp = 1e6;
        let base = base_mesh(
            full,
            c,
            &[Hole {
                rect: hole,
                radius: 6.0,
            }],
            ppp,
        );
        let top = tile(rect(20.0, 20.0, 180.0, 60.0), Corners::Top, 6.0, c, ppp);
        let bottom = tile(rect(20.0, 60.0, 180.0, 100.0), Corners::Bottom, 6.0, c, ppp);
        let sum = mesh_area(&base) + mesh_area(&top) + mesh_area(&bottom);
        assert!((sum - full.area()).abs() < 1e-1, "{sum}");
    }

    #[test]
    fn subtract_edge_cases() {
        let full = rect(0.0, 0.0, 10.0, 10.0);
        assert_eq!(subtract(full, &[]), vec![full]);
        assert!(subtract(full, &[full]).is_empty());
        // A hole larger than the window, holes outside it, an empty window.
        assert!(subtract(full, &[rect(-5.0, -5.0, 20.0, 20.0)]).is_empty());
        assert_eq!(subtract(full, &[rect(20.0, 20.0, 30.0, 30.0)]), vec![full]);
        assert!(subtract(Rect::NOTHING, &[]).is_empty());
        // Overlapping holes (a magnified block over others) are left out once.
        let holes = [rect(2.0, 2.0, 6.0, 6.0), rect(4.0, 4.0, 8.0, 8.0)];
        let rest = subtract(full, &holes);
        assert!(disjoint(&rest));
        assert!((area(&rest) - (100.0 - 16.0 - 16.0 + 4.0)).abs() < 1e-3);
    }

    #[test]
    fn transparency_is_off_unless_switched_on_and_needs_a_restart() {
        // Off at start (the default): switching on needs a restart, off does not.
        assert_eq!(restart_needed(false, true), supported());
        assert!(!restart_needed(false, false));
        // On at start: switching off needs a restart.
        if supported() {
            assert!(restart_needed(true, false));
            assert!(!restart_needed(true, true));
        }
        assert!(!enabled_for(false));
        assert_eq!(enabled_for(true), supported());
    }

    #[test]
    fn opacity_scales_only_when_translucent() {
        // The translucent path needs transparency at start (tests in this process share it;
        // no other test depends on it being off).
        init(true);
        let c = Color32::from_rgb(200, 100, 50);
        apply(100, false);
        assert!(!translucent());
        assert_eq!(bg(c), c);
        // An opaque base is one rectangle, as before.
        let full = rect(0.0, 0.0, 10.0, 10.0);
        let hole = [Hole {
            rect: rect(2.0, 2.0, 8.0, 8.0),
            radius: 2.0,
        }];
        assert!(matches!(base_shape(full, c, &hole, 1.0), Shape::Rect(_)));
        if supported() {
            apply(40, false);
            assert!(translucent());
            assert_eq!(bg(c).a(), 102);
            let Shape::Mesh(m) = base_shape(full, c, &hole, 1.0) else {
                panic!("translucent base is a mesh");
            };
            // Four rectangles around the hole, four corner fans.
            assert!(!m.indices.is_empty() && m.is_valid());
            apply(250, false);
            assert!(!translucent());
        } else {
            apply(40, false);
            assert!(!translucent(), "never translucent without support");
        }
        apply(100, false);
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_build_is_known() {
        // Windows 10 and later report a build of at least 10240.
        assert!(imp::build_for_test().is_some_and(|b| b >= 10_240));
    }
}
