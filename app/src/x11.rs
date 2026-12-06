//! Questions to the X server when the windows are X11 windows (`winsys::is_x11`): where the pointer
//! is and whether its button is held (moving a detached window by its block title, docking it in
//! another window), which monitors there are and which part of them the panels leave free (keeping
//! windows reachable, restoring their positions).
//!
//! One connection of our own (Xlib, loaded at run time like winit does), opened on first use by the
//! UI thread and kept for its lifetime: the queries run once per frame while a window is moved. Errors
//! of these requests go to the error handler winit installed for the process (it logs them); none of
//! the requests below names a window that could vanish.
//!
//! Monitors: RandR 1.5 monitors (`XRRGetMonitors`), else Xinerama screens, else the whole screen.
//! `libXrandr`/`libXinerama` are loaded only if present. X11 knows no work area per monitor: the
//! desktop's `_NET_WORKAREA` (one rectangle over all monitors, without the panels at its outer edges)
//! is cut with each monitor.

use std::cell::RefCell;
use std::ffi::{c_int, c_long, c_uchar, c_uint, c_ulong, c_void};

use eframe::egui::{Pos2, Rect, pos2};
use x11_dl::xinerama;
use x11_dl::xlib::{self, Xlib};
use x11_dl::xrandr::Xrandr;

struct Conn {
    x: Xlib,
    randr: Option<Xrandr>,
    xinerama: Option<xinerama::Xlib>,
    display: *mut xlib::Display,
    root: xlib::Window,
}

impl Conn {
    fn open() -> Option<Self> {
        let x = Xlib::open().ok()?;
        // SAFETY: opens a connection to the display named by DISPLAY (the one winit uses).
        let display = unsafe { (x.XOpenDisplay)(std::ptr::null()) };
        if display.is_null() {
            return None;
        }
        // SAFETY: `display` is open.
        let root = unsafe { (x.XDefaultRootWindow)(display) };
        let randr = Xrandr::open().ok().filter(|r| {
            let (mut ev, mut err, mut major, mut minor) = (0, 0, 0, 0);
            // SAFETY: plain queries with valid out-pointers on the open display.
            unsafe {
                (r.XRRQueryExtension)(display, &mut ev, &mut err) != 0
                    && (r.XRRQueryVersion)(display, &mut major, &mut minor) != 0
                    && (major, minor) >= (1, 5)
            }
        });
        let xinerama = xinerama::Xlib::open().ok().filter(|xi| {
            // SAFETY: as above.
            unsafe { (xi.XineramaIsActive)(display) != 0 }
        });
        Some(Self {
            x,
            randr,
            xinerama,
            display,
            root,
        })
    }

    fn pointer(&self) -> Option<(Pos2, bool)> {
        let (mut root, mut child): (c_ulong, c_ulong) = (0, 0);
        let (mut rx, mut ry, mut wx, mut wy): (c_int, c_int, c_int, c_int) = (0, 0, 0, 0);
        let mut mask: c_uint = 0;
        // SAFETY: all out-pointers are valid locals; the display is open.
        let same_screen = unsafe {
            (self.x.XQueryPointer)(
                self.display,
                self.root,
                &mut root,
                &mut child,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            )
        };
        (same_screen != 0).then(|| {
            (
                pos2(rx as f32, ry as f32),
                // Logical button 1: the primary button, also when the buttons are swapped
                // (the X server maps physical to logical buttons).
                mask & xlib::Button1Mask != 0,
            )
        })
    }

    fn monitors(&self) -> Vec<Rect> {
        let rect = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(x, y), [w, h].into());
        if let Some(r) = &self.randr {
            let mut n: c_int = 0;
            // SAFETY: the extension is there (checked on open); the list is freed below.
            let list = unsafe { (r.XRRGetMonitors)(self.display, self.root, xlib::True, &mut n) };
            if !list.is_null() {
                // SAFETY: `list` holds `n` entries.
                let out: Vec<Rect> = unsafe { std::slice::from_raw_parts(list, n.max(0) as usize) }
                    .iter()
                    .filter(|m| m.width > 0 && m.height > 0)
                    .map(|m| rect(m.x as f32, m.y as f32, m.width as f32, m.height as f32))
                    .collect();
                // SAFETY: allocated by XRRGetMonitors.
                unsafe { (r.XRRFreeMonitors)(list) };
                if !out.is_empty() {
                    return out;
                }
            }
        }
        if let Some(xi) = &self.xinerama {
            let mut n: c_int = 0;
            // SAFETY: Xinerama is active (checked on open); the list is freed below.
            let list = unsafe { (xi.XineramaQueryScreens)(self.display, &mut n) };
            if !list.is_null() {
                // SAFETY: `list` holds `n` entries.
                let out: Vec<Rect> = unsafe { std::slice::from_raw_parts(list, n.max(0) as usize) }
                    .iter()
                    .filter(|s| s.width > 0 && s.height > 0)
                    .map(|s| {
                        rect(
                            f32::from(s.x_org),
                            f32::from(s.y_org),
                            f32::from(s.width),
                            f32::from(s.height),
                        )
                    })
                    .collect();
                // SAFETY: allocated by Xlib.
                unsafe { (self.x.XFree)(list.cast::<c_void>()) };
                if !out.is_empty() {
                    return out;
                }
            }
        }
        // SAFETY: plain queries on the open display.
        let (w, h) = unsafe {
            let screen = (self.x.XDefaultScreen)(self.display);
            (
                (self.x.XDisplayWidth)(self.display, screen),
                (self.x.XDisplayHeight)(self.display, screen),
            )
        };
        if w > 0 && h > 0 {
            vec![rect(0.0, 0.0, w as f32, h as f32)]
        } else {
            Vec::new()
        }
    }

    /// `_NET_WORKAREA` of the current desktop (EWMH; set by most window managers).
    fn work_area(&self) -> Option<Rect> {
        let desktop = self
            .cardinals(c"_NET_CURRENT_DESKTOP", 1)
            .and_then(|v| v.first().copied())
            .unwrap_or(0);
        let all = self.cardinals(c"_NET_WORKAREA", 4 * 64)?;
        let i = usize::try_from(desktop).ok()?.checked_mul(4)?;
        let v = all.get(i..i + 4).or_else(|| all.get(0..4))?;
        (v[2] > 0 && v[3] > 0).then(|| {
            Rect::from_min_size(
                pos2(v[0] as f32, v[1] as f32),
                [v[2] as f32, v[3] as f32].into(),
            )
        })
    }

    /// A CARDINAL property of the root window, at most `max` values.
    fn cardinals(&self, name: &std::ffi::CStr, max: c_long) -> Option<Vec<c_long>> {
        // SAFETY: plain Xlib calls on the open display; all out-pointers are valid locals; the data
        // is freed with XFree. Format 32 data is an array of C longs.
        unsafe {
            let atom = (self.x.XInternAtom)(self.display, name.as_ptr(), xlib::True);
            if atom == 0 {
                return None;
            }
            let mut actual_type: c_ulong = 0;
            let mut format: c_int = 0;
            let (mut n, mut after): (c_ulong, c_ulong) = (0, 0);
            let mut data: *mut c_uchar = std::ptr::null_mut();
            let status = (self.x.XGetWindowProperty)(
                self.display,
                self.root,
                atom,
                0,
                max,
                xlib::False,
                xlib::XA_CARDINAL,
                &mut actual_type,
                &mut format,
                &mut n,
                &mut after,
                &mut data,
            );
            let values = (status == 0 && !data.is_null() && format == 32)
                .then(|| std::slice::from_raw_parts(data.cast::<c_long>(), n as usize).to_vec());
            if !data.is_null() {
                (self.x.XFree)(data.cast::<c_void>());
            }
            values
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // SAFETY: the display was opened by `open` and is used by nobody else.
        unsafe {
            (self.x.XCloseDisplay)(self.display);
        }
    }
}

thread_local! {
    static CONN: RefCell<Option<Option<Conn>>> = const { RefCell::new(None) };
}

/// Runs `f` with this thread's connection (opened on first use; `None` without X server).
fn with_conn<R>(f: impl FnOnce(&Conn) -> R) -> Option<R> {
    CONN.with(|c| {
        let mut c = c.borrow_mut();
        c.get_or_insert_with(Conn::open).as_ref().map(f)
    })
}

/// The pointer in root-window pixels (the space of winit's window positions) and whether the
/// primary button is held.
pub(crate) fn pointer() -> Option<(Pos2, bool)> {
    with_conn(Conn::pointer).flatten()
}

/// The monitors in root-window pixels.
pub(crate) fn monitors() -> Vec<Rect> {
    with_conn(Conn::monitors).unwrap_or_default()
}

/// The free part of each monitor (see the top of this file).
pub(crate) fn work_areas() -> Vec<Rect> {
    with_conn(|c| work_areas_of(&c.monitors(), c.work_area())).unwrap_or_default()
}

/// Each monitor cut with the desktop's work area; a monitor the work area misses stays whole.
pub(crate) fn work_areas_of(monitors: &[Rect], work_area: Option<Rect>) -> Vec<Rect> {
    monitors
        .iter()
        .map(|m| match work_area.map(|w| w.intersect(*m)) {
            Some(i) if i.width() > 0.0 && i.height() > 0.0 => i,
            _ => *m,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }

    #[test]
    fn the_work_area_is_cut_with_each_monitor() {
        // Two monitors side by side, a panel of 32 px at the top of the whole desktop.
        let mons = [r(0.0, 0.0, 1920.0, 1080.0), r(1920.0, 0.0, 4480.0, 1440.0)];
        let wa = Some(r(0.0, 32.0, 4480.0, 1440.0));
        assert_eq!(
            work_areas_of(&mons, wa),
            vec![
                r(0.0, 32.0, 1920.0, 1080.0),
                r(1920.0, 32.0, 4480.0, 1440.0)
            ]
        );
        // Without a work area (no EWMH window manager): the monitors.
        assert_eq!(work_areas_of(&mons, None), mons.to_vec());
        // A work area that misses a monitor (stale value after unplugging): the monitor stays.
        let wa = Some(r(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(work_areas_of(&mons, wa)[1], mons[1]);
        assert!(work_areas_of(&[], wa).is_empty());
    }
}
