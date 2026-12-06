//! Keeping new and restored windows reachable: a window whose title bar lies outside
//! every monitor (a monitor was unplugged, a drop near the edge) cannot be grabbed. The
//! calculation is pure ([`fit_title_bar`]); [`fit_window_pos`] feeds it the real monitors.

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};

/// Height of the title bar (tab bar / block header) that must stay on a monitor (points).
const BAR_H: f32 = 32.0;
/// Width of the title bar that must stay on a monitor (points).
const MIN_VISIBLE_W: f32 = 120.0;

/// Moves a window with outer top-left `pos` and outer `size` so that at least `min_w` of its
/// title bar (`bar_h` high, at the top) lies on one monitor. A window that is fine stays where
/// it is. All values use one unit (e.g. physical pixels). Without monitors: unchanged.
///
/// A window is moved onto the monitor it overlaps most, otherwise onto the nearest one.
pub(crate) fn fit_title_bar(
    pos: Pos2,
    size: Vec2,
    monitors: &[Rect],
    bar_h: f32,
    min_w: f32,
) -> Pos2 {
    if monitors.is_empty() {
        return pos;
    }
    let min_w = min_w.min(size.x).max(1.0);
    let window = Rect::from_min_size(pos, size);
    let bar = Rect::from_min_size(pos, vec2(size.x, bar_h));
    let reachable = |m: &Rect| {
        let i = bar.intersect(*m);
        pos.y >= m.min.y && pos.y + bar_h <= m.max.y && i.width() >= min_w
    };
    if monitors.iter().any(reachable) {
        return pos;
    }
    let area = |m: &Rect| {
        let i = window.intersect(*m);
        if i.width() > 0.0 && i.height() > 0.0 {
            i.width() * i.height()
        } else {
            0.0
        }
    };
    let dist = |m: &Rect| {
        let c = window.center();
        let dx = (m.min.x - c.x).max(0.0).max(c.x - m.max.x);
        let dy = (m.min.y - c.y).max(0.0).max(c.y - m.max.y);
        dx * dx + dy * dy
    };
    let best = monitors.iter().copied().max_by(|a, b| {
        area(a)
            .total_cmp(&area(b))
            .then_with(|| dist(b).total_cmp(&dist(a)))
    });
    let Some(m) = best else {
        return pos;
    };
    let x_lo = m.min.x - size.x + min_w;
    let x_hi = (m.max.x - min_w).max(x_lo);
    let y_hi = (m.max.y - bar_h).max(m.min.y);
    pos2(pos.x.clamp(x_lo, x_hi), pos.y.clamp(m.min.y, y_hi))
}

/// [`fit_title_bar`] for a window position in points, against the work areas of the monitors
/// that exist now (Windows). The scale of the system (primary monitor) converts points to
/// pixels; windows on monitors with another scale are judged with an error of that ratio,
/// which is harmless for "is the title bar reachable".
pub(crate) fn fit_window_pos(pos: Pos2, size: Vec2) -> Pos2 {
    let scale = system_scale();
    let monitors: Vec<Rect> = work_areas()
        .into_iter()
        .map(|r| Rect::from_min_max(r.min / scale, r.max / scale))
        .collect();
    fit_title_bar(pos, size, &monitors, BAR_H, MIN_VISIBLE_W)
}

#[cfg(windows)]
fn system_scale() -> f32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    // SAFETY: plain query without arguments.
    let dpi = unsafe { GetDpiForSystem() };
    if dpi >= 48 { dpi as f32 / 96.0 } else { 1.0 }
}

/// winit's scale factor (points to pixels) as last seen by a window; 0 = not known yet.
#[cfg(not(windows))]
static NATIVE_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Notes winit's scale factor of a window (Linux: there is no system-wide value to ask; X11
/// windows of one desktop normally share one scale, `Xft.dpi`). Windows: nothing to do.
pub(crate) fn note_scale(native_ppp: Option<f32>) {
    #[cfg(not(windows))]
    if let Some(s) = native_ppp.filter(|s| s.is_finite() && *s > 0.0) {
        NATIVE_SCALE.store(s.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(windows)]
    let _ = native_ppp;
}

#[cfg(not(windows))]
fn system_scale() -> f32 {
    let s = f32::from_bits(NATIVE_SCALE.load(std::sync::atomic::Ordering::Relaxed));
    if s > 0.0 { s } else { 1.0 }
}

/// Work areas of all monitors in physical pixels (the taskbar is excluded).
#[cfg(windows)]
fn work_areas() -> Vec<Rect> {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };

    const EMPTY: RECT = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        // SAFETY: `data` is the address of the `Vec` passed below, alive during the call.
        let out = unsafe { &mut *(data as *mut Vec<Rect>) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: EMPTY,
            rcWork: EMPTY,
            dwFlags: 0,
        };
        // SAFETY: `info` is a valid MONITORINFO with `cbSize` set.
        if unsafe { GetMonitorInfoW(m, &mut info) } != 0 {
            let w = info.rcWork;
            out.push(Rect::from_min_max(
                pos2(w.left as f32, w.top as f32),
                pos2(w.right as f32, w.bottom as f32),
            ));
        }
        1
    }

    let mut out: Vec<Rect> = Vec::new();
    // SAFETY: the callback only uses `data` as the `Vec` above, which outlives the call.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect),
            &mut out as *mut Vec<Rect> as LPARAM,
        );
    }
    out
}

/// X11: the monitors without the panels (x11.rs). Wayland and other systems: none, every position
/// is accepted (on Wayland no position is set anyway).
#[cfg(target_os = "linux")]
fn work_areas() -> Vec<Rect> {
    if crate::winsys::is_x11() {
        crate::x11::work_areas()
    } else {
        Vec::new()
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn work_areas() -> Vec<Rect> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }
    fn fit(pos: Pos2, size: Vec2, mons: &[Rect]) -> Pos2 {
        fit_title_bar(pos, size, mons, 32.0, 120.0)
    }
    const SIZE: Vec2 = vec2(800.0, 600.0);

    #[test]
    fn a_reachable_window_stays() {
        let m = [r(0.0, 0.0, 1920.0, 1040.0)];
        assert_eq!(fit(pos2(100.0, 50.0), SIZE, &m), pos2(100.0, 50.0));
        // Partly off to the left, but the title bar is mostly visible.
        assert_eq!(fit(pos2(-600.0, 50.0), SIZE, &m), pos2(-600.0, 50.0));
    }

    #[test]
    fn a_window_on_an_unplugged_monitor_comes_back() {
        // The second monitor (x 1920..3840) is gone.
        let m = [r(0.0, 0.0, 1920.0, 1040.0)];
        let p = fit(pos2(2500.0, 100.0), SIZE, &m);
        assert_eq!(p, pos2(1800.0, 100.0));
        let p = fit(pos2(-5000.0, 100.0), SIZE, &m);
        assert_eq!(p, pos2(-680.0, 100.0));
    }

    #[test]
    fn the_title_bar_must_not_leave_the_top_or_bottom() {
        let m = [r(0.0, 0.0, 1920.0, 1040.0)];
        assert_eq!(fit(pos2(100.0, -40.0), SIZE, &m), pos2(100.0, 0.0));
        assert_eq!(fit(pos2(100.0, 1500.0), SIZE, &m), pos2(100.0, 1008.0));
    }

    #[test]
    fn the_monitor_with_the_largest_overlap_wins() {
        let m = [r(0.0, 0.0, 1920.0, 1040.0), r(1920.0, 0.0, 3840.0, 1040.0)];
        // Title bar above both monitors, window mostly over the right one.
        let p = fit(pos2(2000.0, -200.0), SIZE, &m);
        assert_eq!(p, pos2(2000.0, 0.0));
        // Nothing overlaps: the nearest monitor.
        let p = fit(pos2(5000.0, 100.0), SIZE, &m);
        assert_eq!(p, pos2(3720.0, 100.0));
    }

    #[test]
    fn negative_monitor_and_no_monitors() {
        let m = [r(-1920.0, 0.0, 0.0, 1040.0), r(0.0, 0.0, 1920.0, 1040.0)];
        assert_eq!(fit(pos2(-1000.0, 20.0), SIZE, &m), pos2(-1000.0, 20.0));
        assert_eq!(fit(pos2(9.0, 9.0), SIZE, &[]), pos2(9.0, 9.0));
    }

    #[test]
    fn a_narrow_window_needs_only_its_own_width() {
        let m = [r(0.0, 0.0, 1000.0, 800.0)];
        let p = fit_title_bar(pos2(990.0, 10.0), vec2(80.0, 200.0), &m, 32.0, 120.0);
        // 80 wide: all 80 must be visible.
        assert_eq!(p, pos2(920.0, 10.0));
    }
}
