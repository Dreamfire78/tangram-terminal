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

/// A monitor: its work area (taskbar excluded, physical pixels) and its scale (pixels per point).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Monitor {
    pub work: Rect,
    pub scale: f32,
}

/// The most of a monitor's work area a window may take when it is placed without a position
/// (first start): the rest stays visible around it.
pub(crate) const FIRST_WINDOW_SHARE: f32 = 0.9;

/// Fits a window into the work area of a monitor. `size` (inner, points) and `pos` (outer top-left,
/// points) are those of a window with scale `src_scale` (pixels per point); the result is in points
/// again, in the scale of the monitor the window ends up on.
///
/// * With a position: a window that lies completely on the monitors' work areas stays as it is
///   (also one that spans two monitors). Otherwise it goes to the monitor it overlaps most (else
///   the nearest), is made no larger than that work area and is moved inside it.
/// * Without a position and with `center`: the window goes to the primary monitor (the one whose work area starts nearest
///   to the pixel origin), takes at most [`FIRST_WINDOW_SHARE`] of the work area and
///   is centered there.
/// * Without a position and without `center`, or without monitors (Wayland): unchanged.
pub(crate) fn place_window(
    pos: Option<Pos2>,
    size: Vec2,
    src_scale: f32,
    monitors: &[Monitor],
    center: bool,
) -> (Vec2, Option<Pos2>) {
    let valid = |m: &&Monitor| m.scale.is_finite() && m.scale > 0.0 && m.work.is_positive();
    let monitors: Vec<Monitor> = monitors.iter().filter(valid).copied().collect();
    let src = if src_scale.is_finite() && src_scale > 0.0 {
        src_scale
    } else {
        1.0
    };
    if monitors.is_empty() || !size.x.is_finite() || !size.y.is_finite() {
        return (size, pos);
    }
    let overlap = |a: Rect, b: Rect| {
        let i = a.intersect(b);
        if i.width() > 0.0 && i.height() > 0.0 {
            i.width() * i.height()
        } else {
            0.0
        }
    };
    // Target monitor, window size in its pixels, and the share of it the window may take.
    let (m, size_px, share, pos_px) = match pos.filter(|p| p.x.is_finite() && p.y.is_finite()) {
        Some(p) => {
            let (p_px, s_px) = (p.to_vec2() * src, size * src);
            let win = Rect::from_min_size(p_px.to_pos2(), s_px);
            let covered: f32 = monitors.iter().map(|m| overlap(win, m.work)).sum();
            if covered >= win.area() * 0.999 {
                return (size, Some(p));
            }
            let dist = |m: &Monitor| {
                let c = win.center();
                let dx = (m.work.min.x - c.x).max(0.0).max(c.x - m.work.max.x);
                let dy = (m.work.min.y - c.y).max(0.0).max(c.y - m.work.max.y);
                dx * dx + dy * dy
            };
            let best = monitors.iter().max_by(|a, b| {
                overlap(win, a.work)
                    .total_cmp(&overlap(win, b.work))
                    .then_with(|| dist(b).total_cmp(&dist(a)))
            });
            let Some(m) = best else {
                return (size, pos);
            };
            // Another monitor may have another scale: the size in points stays, the pixels change.
            (*m, size * m.scale, 1.0, Some(p_px.to_pos2()))
        }
        None if center => {
            // The primary monitor owns the pixel origin; its work area starts near it (a taskbar at the
            // top or left moves it a little), every other monitor starts farther away.
            let primary = monitors
                .iter()
                .min_by(|a, b| {
                    a.work
                        .min
                        .to_vec2()
                        .length()
                        .total_cmp(&b.work.min.to_vec2().length())
                })
                .unwrap_or(&monitors[0]);
            (*primary, size * primary.scale, FIRST_WINDOW_SHARE, None)
        }
        None => return (size, pos),
    };
    let work = m.work;
    let capped = vec2(
        size_px.x.min(work.width() * share),
        size_px.y.min(work.height() * share),
    );
    let new_pos = match pos_px {
        Some(p) => pos2(
            p.x.clamp(work.min.x, (work.max.x - capped.x).max(work.min.x)),
            p.y.clamp(work.min.y, (work.max.y - capped.y).max(work.min.y)),
        ),
        None => pos2(
            work.min.x + (work.width() - capped.x) / 2.0,
            work.min.y + (work.height() - capped.y) / 2.0,
        ),
    };
    // Unchanged sizes keep their exact value (no rounding through pixels).
    let new_size = vec2(
        if capped.x < size_px.x {
            capped.x / m.scale
        } else {
            size.x
        },
        if capped.y < size_px.y {
            capped.y / m.scale
        } else {
            size.y
        },
    );
    (new_size, Some((new_pos.to_vec2() / m.scale).to_pos2()))
}

/// [`place_window`] with the monitors that exist now. `src_scale`: the scale of the window the
/// numbers come from (`None`: the system's).
pub(crate) fn place_window_now(
    pos: Option<Pos2>,
    size: Vec2,
    src_scale: Option<f32>,
    center: bool,
) -> (Vec2, Option<Pos2>) {
    let src = src_scale.unwrap_or_else(system_scale);
    place_window(pos, size, src, &monitors(), center)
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
fn work_areas() -> Vec<Rect> {
    monitors().into_iter().map(|m| m.work).collect()
}

/// All monitors with work area and scale.
#[cfg(windows)]
fn monitors() -> Vec<Monitor> {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    const EMPTY: RECT = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        // SAFETY: `data` is the address of the `Vec` passed below, alive during the call.
        let out = unsafe { &mut *(data as *mut Vec<Monitor>) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: EMPTY,
            rcWork: EMPTY,
            dwFlags: 0,
        };
        // SAFETY: `info` is a valid MONITORINFO with `cbSize` set.
        if unsafe { GetMonitorInfoW(m, &mut info) } != 0 {
            let w = info.rcWork;
            let (mut dx, mut dy) = (0u32, 0u32);
            // SAFETY: valid monitor handle and two output integers.
            let ok = unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) } == 0;
            out.push(Monitor {
                work: Rect::from_min_max(
                    pos2(w.left as f32, w.top as f32),
                    pos2(w.right as f32, w.bottom as f32),
                ),
                scale: if ok && dx >= 48 {
                    dx as f32 / 96.0
                } else {
                    1.0
                },
            });
        }
        1
    }

    let mut out: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only uses `data` as the `Vec` above, which outlives the call.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect),
            &mut out as *mut Vec<Monitor> as LPARAM,
        );
    }
    out
}

/// X11: the monitors without the panels (x11.rs), all with the one scale of the desktop.
/// Wayland and other systems: none, every position is accepted (on Wayland no position is set
/// anyway).
#[cfg(target_os = "linux")]
fn monitors() -> Vec<Monitor> {
    if crate::winsys::is_x11() {
        let scale = system_scale();
        crate::x11::work_areas()
            .into_iter()
            .map(|work| Monitor { work, scale })
            .collect()
    } else {
        Vec::new()
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn monitors() -> Vec<Monitor> {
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

    fn mon(x0: f32, y0: f32, x1: f32, y1: f32, scale: f32) -> Monitor {
        Monitor {
            work: r(x0, y0, x1, y1),
            scale,
        }
    }

    #[test]
    fn the_first_window_takes_at_most_90_percent_and_is_centered() {
        // The case of the finding: work area 2018 x 1088 at 150 %, window 1100 x 700 points
        // = 1650 x 1050 pixels.
        let m = [mon(0.0, 0.0, 2018.0, 1088.0, 1.5)];
        let (size, pos) = place_window(None, vec2(1100.0, 700.0), 1.5, &m, true);
        // 90 % of the height: 979.2 px = 652.8 points; the width (1650 px) is under 1816 px.
        assert!((size.y - 652.8).abs() < 0.01, "{size:?}");
        assert_eq!(size.x, 1100.0);
        let p = pos.map(|p| p * 1.5);
        assert!(p.is_some_and(|p| (p.x - 184.0).abs() < 0.01 && (p.y - 54.4).abs() < 0.01));
        // Fits at once: stays as it is, but centered.
        let m = [mon(0.0, 0.0, 3840.0, 2100.0, 1.0)];
        let (size, pos) = place_window(None, vec2(1100.0, 700.0), 1.0, &m, true);
        assert_eq!(size, vec2(1100.0, 700.0));
        assert_eq!(pos, Some(pos2(1370.0, 700.0)));
    }

    #[test]
    fn without_centering_or_monitors_nothing_changes() {
        let m = [mon(0.0, 0.0, 800.0, 600.0, 1.0)];
        assert_eq!(
            place_window(None, vec2(1100.0, 700.0), 1.0, &m, false),
            (vec2(1100.0, 700.0), None)
        );
        assert_eq!(
            place_window(None, vec2(1100.0, 700.0), 1.0, &[], true),
            (vec2(1100.0, 700.0), None)
        );
        let p = Some(pos2(5000.0, 5000.0));
        assert_eq!(
            place_window(p, vec2(100.0, 100.0), 1.0, &[], true),
            (vec2(100.0, 100.0), p)
        );
    }

    #[test]
    fn the_first_window_goes_to_the_primary_monitor() {
        // The secondary monitor lies left of the primary (the origin).
        let m = [
            mon(-1920.0, 0.0, 0.0, 1040.0, 1.0),
            mon(0.0, 0.0, 1920.0, 1040.0, 1.0),
        ];
        let (_, pos) = place_window(None, vec2(1000.0, 600.0), 1.0, &m, true);
        assert_eq!(pos, Some(pos2(460.0, 220.0)));
    }

    #[test]
    fn a_saved_window_under_the_taskbar_is_pushed_up() {
        // The saved window reaches under the taskbar (work area ends at y 1040).
        let m = [mon(0.0, 0.0, 1920.0, 1040.0, 1.0)];
        let (size, pos) =
            place_window(Some(pos2(100.0, 600.0)), vec2(800.0, 600.0), 1.0, &m, false);
        assert_eq!(size, vec2(800.0, 600.0));
        assert_eq!(pos, Some(pos2(100.0, 440.0)));
        // A window inside stays exactly.
        let q = Some(pos2(100.0, 50.0));
        assert_eq!(
            place_window(q, vec2(800.0, 600.0), 1.0, &m, true),
            (vec2(800.0, 600.0), q)
        );
    }

    #[test]
    fn a_window_larger_than_the_work_area_shrinks_to_it() {
        let m = [mon(0.0, 0.0, 1920.0, 1040.0, 1.0)];
        let (size, pos) = place_window(
            Some(pos2(-50.0, -50.0)),
            vec2(3000.0, 2000.0),
            1.0,
            &m,
            false,
        );
        assert_eq!(size, vec2(1920.0, 1040.0));
        assert_eq!(pos, Some(pos2(0.0, 0.0)));
    }

    #[test]
    fn a_window_of_an_unplugged_monitor_comes_back_with_the_scale_of_the_remaining_one() {
        // Saved on a second monitor at 100 % (pixels 1920..3840); now only a 150 % monitor is left.
        let m = [mon(0.0, 0.0, 2560.0, 1400.0, 1.5)];
        let (size, pos) = place_window(
            Some(pos2(2000.0, 100.0)),
            vec2(1000.0, 600.0),
            1.0,
            &m,
            false,
        );
        // 1000 points are 1500 px here: x at most 2560 - 1500 = 1060 px = 706.7 points.
        assert_eq!(size, vec2(1000.0, 600.0));
        let p = pos.unwrap_or_default();
        assert!((p.x - 1060.0 / 1.5).abs() < 0.01, "{p:?}");
        assert!((p.y - 100.0 / 1.5).abs() < 0.01, "{p:?}");
    }

    #[test]
    fn a_window_across_two_monitors_stays() {
        let m = [
            mon(0.0, 0.0, 1920.0, 1040.0, 1.0),
            mon(1920.0, 0.0, 3840.0, 1040.0, 1.0),
        ];
        let p = Some(pos2(1500.0, 100.0));
        assert_eq!(
            place_window(p, vec2(900.0, 500.0), 1.0, &m, true),
            (vec2(900.0, 500.0), p)
        );
    }

    #[test]
    fn a_window_goes_to_the_monitor_it_overlaps_most() {
        let m = [
            mon(0.0, 0.0, 1920.0, 1040.0, 1.0),
            mon(1920.0, 0.0, 3000.0, 800.0, 1.0),
        ];
        // Mostly on the small right monitor, and too tall for it.
        let (size, pos) = place_window(
            Some(pos2(2200.0, 400.0)),
            vec2(700.0, 900.0),
            1.0,
            &m,
            false,
        );
        assert_eq!(size, vec2(700.0, 800.0));
        assert_eq!(pos, Some(pos2(2200.0, 0.0)));
    }

    #[test]
    fn broken_numbers_do_not_panic() {
        let m = [mon(0.0, 0.0, 1920.0, 1040.0, 1.0)];
        let _ = place_window(Some(pos2(f32::NAN, 0.0)), vec2(100.0, 100.0), 0.0, &m, true);
        let _ = place_window(None, vec2(f32::NAN, 0.0), 1.0, &m, true);
        let bad = [mon(0.0, 0.0, 0.0, 0.0, 0.0)];
        assert_eq!(
            place_window(None, vec2(10.0, 10.0), 1.0, &bad, true),
            (vec2(10.0, 10.0), None)
        );
    }
}
