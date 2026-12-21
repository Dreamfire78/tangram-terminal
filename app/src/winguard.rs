//! Keeps window sizes within what the GPU can draw, whoever changes them.
//!
//! eframe/egui-wgpu configure a window's wgpu surface with the window's client size as it is.
//! A surface larger than `max_texture_dimension_2d` (egui-wgpu asks for 8192 by default) is a
//! wgpu validation error, and wgpu's default handler panics – the whole program ends with all
//! its shells. Window sizes are not only ours to choose: other programs (window managers such
//! as PowerToys FancyZones, test helpers, `MoveWindow` from anywhere), snapping, monitor and
//! DPI changes move and resize our windows. So on Windows every window of the event loop
//! thread is subclassed when it is created:
//!
//! - `WM_WINDOWPOSCHANGING`: width and height are clamped (every size change – `SetWindowPos`,
//!   `MoveWindow`, maximize, snap, DPI change, dragging – passes here) to the GPU limit and to
//!   the size of the virtual screen (all monitors) plus a margin. The second limit matters as
//!   much: a 16384×16384 window is within the DX12 limit but needs 1 GiB of video memory per
//!   swap chain buffer – buffer creation then failed and egui-wgpu panicked
//!   (`renderer.rs`, "Failed to create staging buffer"). A window larger than all monitors
//!   shows nothing more anyway;
//! - `WM_GETMINMAXINFO`: the same limits for maximizing and interactive sizing;
//! - `WM_NCCALCSIZE`: a window in full screen gets the whole monitor as its client area (winit
//!   cuts it to the work area when it was maximized, which left a black strip where the taskbar
//!   is, and shifts it down by one pixel otherwise, which took the monitor's top row from the
//!   window; see [`nc_client`]);
//! - the invisible root window (rootwin.rs) keeps its size, position and visibility,
//!   is never minimized or maximized and keeps its tool-window style (winit rewrites the
//!   extended style from its own flags now and then, which dropped it);
//! - the session windows have no system title bar (frame.rs): `WM_NCHITTEST` answers
//!   the edge codes in a border of [`crate::frame::RESIZE_BORDER`] points inside the window
//!   (winit's undecorated windows have no non-client area), and on creation DWM is asked for
//!   rounded corners (Windows 11; Windows 10 ignores it);
//! - `WM_MOUSEACTIVATE`: a left press on a block header or tab of an inactive window does not
//!   activate it (`dragsource.rs`), so a block can be dragged onto a window in front of it;
//! - `WM_SETCURSOR` in the client area shows the RDP server's pointer while the mouse is over an
//!   RDP image (`rdpcursor.rs`), and its private refresh message re-applies the cursor;
//! - translucent windows (glass.rs; only with `window.transparent` at start,
//!   Otherwise windows are opaque, always in the "opaque" state below, and no
//!   backdrop is set): under the composition swap chain lies
//!   the GDI redirection surface of the window (`WS_EX_NOREDIRECTIONBITMAP` would remove it,
//!   but it can only be set at creation and egui-winit does not pass it on). It shows where
//!   the swap chain has not drawn yet – for a moment at the new edge when the window grows.
//!   Translucent: `WM_ERASEBKGND` clears it black, which the blur-behind that winit switches on
//!   for transparent windows makes see-through. Opaque: blur-behind is switched off and the
//!   surface is cleared in the window colour, so a growing window shows its colour at the
//!   edge, not the desktop. The Acrylic backdrop (`DWMWA_SYSTEMBACKDROP_TYPE`) is switched
//!   for all windows as well; new windows get the current state with the next frame.
//!
//! The hook that does the subclassing (`WH_CBT`, `HCBT_CREATEWND`) is a thread hook of our own
//! event loop thread; it does not touch windows of other programs.

// The size rules serve the Windows window procedure; elsewhere only the tests use them.
#![cfg_attr(not(windows), allow(dead_code))]

/// Smallest `max_texture_dimension_2d` a device may have here: egui-wgpu requires 8192 (main.rs
/// raises it to what the adapter supports, which is known once the device exists).
const MIN_MAX_SIDE: u32 = 8192;

// Win32 values (cross-platform copies so that the rules below can be tested anywhere).
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_HIDEWINDOW: u32 = 0x0080;

/// Room beyond the virtual screen (pixels): maximized windows reach over the monitor edge by
/// their frame, and a window may hang over the screen edges a little.
const SCREEN_MARGIN: i32 = 512;

/// The part of a `WINDOWPOS` that the guard looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PosChange {
    flags: u32,
    cx: i32,
    cy: i32,
}

/// Largest allowed window width and height in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Limits {
    w: i32,
    h: i32,
}

/// The limits for a GPU limit (`max_texture_dimension_2d`) and a virtual screen of
/// `screen_w`×`screen_h` pixels (0 = unknown: only the GPU limit applies).
fn limits(max_texture_side: u32, screen_w: i32, screen_h: i32) -> Limits {
    let tex = i32::try_from(max_texture_side).unwrap_or(i32::MAX);
    let side = |screen: i32| {
        if screen > 0 {
            tex.min(screen.saturating_add(SCREEN_MARGIN))
        } else {
            tex
        }
    };
    Limits {
        w: side(screen_w),
        h: side(screen_h),
    }
}

/// The change a window may make. Any window: width and height within the limits (the client
/// area is never larger than the window, so it fits the surface limit too). The root window:
/// no move, no resize, no hiding, no activation – only z-order and frame changes pass.
fn guard_pos(c: PosChange, root: bool, lim: Limits) -> PosChange {
    let mut c = c;
    if root {
        c.flags = (c.flags | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) & !SWP_HIDEWINDOW;
    }
    if c.flags & SWP_NOSIZE == 0 {
        c.cx = c.cx.clamp(0, lim.w);
        c.cy = c.cy.clamp(0, lim.h);
    }
    c
}

/// A maximum size from `WM_GETMINMAXINFO`, limited to `max`.
fn clamp_max(v: i32, max: i32) -> i32 {
    v.clamp(0, max)
}

/// Win32 `WS_THICKFRAME` (`WS_SIZEBOX`): winit removes it, with the rest of
/// `WS_OVERLAPPEDWINDOW`, while a window is in full screen.
const WS_THICKFRAME: u32 = 0x0004_0000;

/// A screen rectangle in pixels (left, top, right, bottom), a copy of the Win32 `RECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScreenRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// The client rectangle a window gets from `WM_NCCALCSIZE`. Borderless full screen drops the
/// frame styles and lays the window over the whole monitor, but winit still answers as for a
/// window with its frame:
///
/// - a maximized undecorated window gets the work area of its monitor (without that it would
///   include the frame that hangs over the monitor edge): in full screen from maximized a black
///   strip as wide as the taskbar stayed;
/// - any other undecorated window with a shadow gets its client area shifted down by one pixel
///   (winit's trick for the shadow): in full screen from a normal window the monitor's top
///   pixel row was not part of the window, so the pointer at the top edge of the screen left it
///   (the bar of the RDP full screen never came), and the bottom row hung off the
///   monitor.
///
/// A window without a sizing frame that covers exactly its monitor is in full screen: its
/// client area is the whole window. Everything else keeps winit's answer (after leaving full
/// screen the window covers the monitor for a moment too, but has its frame styles back).
fn nc_client(
    proposed: ScreenRect,
    winit: ScreenRect,
    style: u32,
    monitor: Option<ScreenRect>,
) -> ScreenRect {
    if style & WS_THICKFRAME == 0 && monitor == Some(proposed) {
        proposed
    } else {
        winit
    }
}

/// Show commands that would minimize or maximize a window (refused for the root window).
fn changes_min_max(cmd: i32) -> bool {
    // SW_SHOWMINIMIZED, SW_MAXIMIZE, SW_MINIMIZE, SW_SHOWMINNOACTIVE, SW_FORCEMINIMIZE
    matches!(cmd, 2 | 3 | 6 | 7 | 11)
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{
        DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmEnableBlurBehindWindow, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, CreateRectRgn, CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW,
        HDC, InvalidateRect, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CallWindowProcW, EnumThreadWindows, GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC,
        GetClassNameW, GetClientRect, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW,
        GetWindowRect, HCBT_CREATEWND, HCBT_MINMAX, HTCLIENT, IsIconic, IsZoomed, MA_NOACTIVATE,
        MINMAXINFO, NCCALCSIZE_PARAMS, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, STYLESTRUCT,
        SetWindowLongPtrW, SetWindowsHookExW, WH_CBT, WINDOWPOS, WM_CREATE, WM_DISPLAYCHANGE,
        WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_MOUSEACTIVATE,
        WM_NCCALCSIZE, WM_NCHITTEST, WM_SETCURSOR, WM_STYLECHANGING, WM_WINDOWPOSCHANGING, WNDPROC,
        WS_SIZEBOX,
    };

    use super::{
        Limits, MIN_MAX_SIDE, PosChange, ScreenRect, changes_min_max, clamp_max, guard_pos, limits,
        nc_client,
    };
    use crate::frame::{RESIZE_BORDER, RESIZE_CORNER, edge_at, hit_code};

    type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

    /// Window class of winit's windows (`WindowAttributesExtWindows::with_class_name` default).
    const WINIT_CLASS: &str = "Window Class";

    /// The CBT hook (kept for the life of the process).
    static HOOK: AtomicIsize = AtomicIsize::new(0);
    /// winit's window procedure, replaced by ours on every winit window.
    static CLASS_PROC: AtomicIsize = AtomicIsize::new(0);
    /// The root window (0 until eframe has set it up; it is not guarded before).
    static ROOT: AtomicIsize = AtomicIsize::new(0);
    /// GPU limit for window sides in pixels.
    static MAX_SIDE: AtomicU32 = AtomicU32::new(MIN_MAX_SIDE);
    /// The event loop thread (0 until `install`): its windows are ours.
    static THREAD: AtomicU32 = AtomicU32::new(0);
    /// Acrylic backdrop wanted for the session windows (glass.rs).
    static BACKDROP: AtomicBool = AtomicBool::new(false);
    /// The window background is opaque (glass.rs; winit creates windows see-through).
    static OPAQUE: AtomicBool = AtomicBool::new(false);
    /// Colour (`COLORREF`) for the redirection surface of opaque windows.
    static SURFACE_COLOR: AtomicU32 = AtomicU32::new(0);
    /// A window was created since the last [`set_glass`].
    static NEW_WINDOW: AtomicBool = AtomicBool::new(true);

    pub fn install() {
        // SAFETY: no preconditions.
        THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
        // SAFETY: a thread hook (thread id of the calling thread, no module handle) whose
        // procedure lives in this executable for the life of the process.
        let hook = unsafe {
            SetWindowsHookExW(
                WH_CBT,
                Some(cbt_proc),
                std::ptr::null_mut(),
                GetCurrentThreadId(),
            )
        };
        HOOK.store(hook as isize, Ordering::Relaxed);
    }

    pub fn attach(cc: &eframe::CreationContext<'_>) {
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            let max = rs.device.limits().max_texture_dimension_2d;
            MAX_SIDE.store(max.max(1), Ordering::Relaxed);
        }
        if let Ok(handle) = cc.window_handle()
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            ROOT.store(h.hwnd.get(), Ordering::Relaxed);
        }
    }

    /// The limits now (monitors come and go, so the virtual screen is read every time; the
    /// process is per-monitor DPI aware, the values are physical pixels).
    fn current_limits() -> Limits {
        // SAFETY: GetSystemMetrics has no preconditions.
        let (w, h) = unsafe {
            (
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        limits(MAX_SIDE.load(Ordering::Relaxed), w, h)
    }

    fn is_winit_window(hwnd: HWND) -> bool {
        let mut buf = [0u16; 64];
        // SAFETY: `buf` is valid for `buf.len()` UTF-16 units; `hwnd` is a window being created
        // on this thread.
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        let n = usize::try_from(n).unwrap_or(0).min(buf.len());
        String::from_utf16_lossy(&buf[..n]) == WINIT_CLASS
    }

    fn class_proc() -> WNDPROC {
        let p = CLASS_PROC.load(Ordering::Relaxed);
        if p == 0 {
            return None;
        }
        // SAFETY: `p` was read from GWLP_WNDPROC of a winit window, i.e. it is a valid window
        // procedure of this process (winit's), stored unchanged.
        Some(unsafe { std::mem::transmute::<isize, Proc>(p) })
    }

    /// The edge hit code for the screen point in `lparam` of `WM_NCHITTEST`, if the window is
    /// resizable and neither maximized, minimized nor full screen (winit drops `WS_SIZEBOX` for
    /// full screen).
    fn edge_hit(hwnd: HWND, lparam: LPARAM) -> Option<isize> {
        // SAFETY: plain queries on a live window of this thread; `r` is a valid RECT.
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let (style, zoomed, iconic, dpi, ok) = unsafe {
            (
                GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
                IsZoomed(hwnd) != 0,
                IsIconic(hwnd) != 0,
                GetDpiForWindow(hwnd),
                GetWindowRect(hwnd, &mut r) != 0,
            )
        };
        if !ok || style & WS_SIZEBOX == 0 || zoomed || iconic {
            return None;
        }
        // Screen coordinates, signed 16-bit each (GET_X_LPARAM / GET_Y_LPARAM).
        let x = (lparam & 0xffff) as u16 as i16 as i32;
        let y = ((lparam >> 16) & 0xffff) as u16 as i16 as i32;
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        edge_at(
            (x - r.left) as f32,
            (y - r.top) as f32,
            (r.right - r.left) as f32,
            (r.bottom - r.top) as f32,
            (RESIZE_BORDER * scale).round(),
            (RESIZE_CORNER * scale).round(),
        )
        .map(hit_code)
    }

    /// Rounded corners for a new window (Windows 11; earlier versions refuse the attribute,
    /// the corners stay square).
    fn round_corners(hwnd: HWND) {
        let pref = DWMWCP_ROUND;
        // SAFETY: `pref` lives for the call and has the size given; `hwnd` is a live window.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&pref as *const i32).cast(),
                std::mem::size_of_val(&pref) as u32,
            );
        }
    }

    /// Acrylic behind the window, or no system backdrop (Windows 11 22H2+; earlier versions
    /// refuse the attribute, which glass.rs does not ask for there).
    fn apply_backdrop(hwnd: HWND, on: bool) {
        let kind = if on {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_NONE
        };
        // SAFETY: `kind` lives for the call and has the size given; `hwnd` is a live window.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                (&kind as *const i32).cast(),
                std::mem::size_of_val(&kind) as u32,
            );
        }
    }

    /// See-through redirection surface (winit's blur-behind with an empty region) or an
    /// opaque one.
    fn apply_surface(hwnd: HWND, opaque: bool) {
        // SAFETY: plain DWM/GDI calls on a live window; the region lives until it is deleted
        // after the call (DWM copies it).
        unsafe {
            let region = if opaque {
                std::ptr::null_mut()
            } else {
                CreateRectRgn(0, 0, -1, -1)
            };
            let bb = DWM_BLURBEHIND {
                dwFlags: if opaque {
                    DWM_BB_ENABLE
                } else {
                    DWM_BB_ENABLE | DWM_BB_BLURREGION
                },
                fEnable: i32::from(!opaque),
                hRgnBlur: region,
                fTransitionOnMaximized: 0,
            };
            DwmEnableBlurBehindWindow(hwnd, &bb);
            if !region.is_null() {
                DeleteObject(region);
            }
            // Cleared again (black or the window colour) with the next paint.
            InvalidateRect(hwnd, std::ptr::null(), 1);
        }
    }

    /// Takes over the state of glass.rs for all session windows: what changed, and everything
    /// for windows created since the last call (winit sets blur-behind after `WM_CREATE`).
    pub fn set_glass(opaque: bool, surface_rgb: [u8; 3], acrylic: bool) {
        let thread = THREAD.load(Ordering::Relaxed);
        if thread == 0 {
            return;
        }
        let [r, g, b] = surface_rgb;
        SURFACE_COLOR.store(
            u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16),
            Ordering::Relaxed,
        );
        let fresh = NEW_WINDOW.swap(false, Ordering::Relaxed);
        let opaque_changed = OPAQUE.swap(opaque, Ordering::Relaxed) != opaque;
        let acrylic_changed = BACKDROP.swap(acrylic, Ordering::Relaxed) != acrylic;
        if !(fresh || opaque_changed || acrylic_changed) {
            return;
        }
        unsafe extern "system" fn each(hwnd: HWND, _: LPARAM) -> i32 {
            if hwnd as isize != ROOT.load(Ordering::Relaxed) && is_winit_window(hwnd) {
                apply_surface(hwnd, OPAQUE.load(Ordering::Relaxed));
                apply_backdrop(hwnd, BACKDROP.load(Ordering::Relaxed));
            }
            1
        }
        // SAFETY: enumerates the top-level windows of our own event loop thread; the callback
        // only reads their class and sets DWM attributes.
        unsafe {
            EnumThreadWindows(thread, Some(each), 0);
        }
    }

    /// Clears the GDI redirection surface (see the module documentation).
    fn erase(hwnd: HWND, hdc: HDC) {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let color = if OPAQUE.load(Ordering::Relaxed) {
            SURFACE_COLOR.load(Ordering::Relaxed)
        } else {
            0 // black: see-through with blur-behind
        };
        // SAFETY: `hdc` is the device context of `WM_ERASEBKGND` for `hwnd`; `rc` is valid;
        // the brush is deleted after use.
        unsafe {
            if GetClientRect(hwnd, &mut rc) != 0 {
                let brush = CreateSolidBrush(color);
                if !brush.is_null() {
                    FillRect(hdc, &rc, brush);
                    DeleteObject(brush);
                }
            }
        }
    }

    fn screen_rect(r: RECT) -> ScreenRect {
        ScreenRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }

    /// The whole rectangle of the monitor that `r` lies on (as winit picks it in
    /// `WM_NCCALCSIZE`: `MonitorFromRect`), if any.
    fn monitor_rect(r: &RECT) -> Option<ScreenRect> {
        // SAFETY: `r` is a valid rectangle; `info` is a valid MONITORINFO with its size set.
        unsafe {
            let m = MonitorFromRect(r, MONITOR_DEFAULTTONULL);
            if m.is_null() {
                return None;
            }
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            (GetMonitorInfoW(m, &mut info) != 0).then(|| screen_rect(info.rcMonitor))
        }
    }

    unsafe extern "system" fn cbt_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let hwnd = wparam as HWND;
        if code >= 0 {
            let code = code as u32;
            if code == HCBT_CREATEWND && is_winit_window(hwnd) {
                // SAFETY: `hwnd` is a winit window that is being created on this thread; its
                // procedure is winit's class procedure, which `wnd_proc` forwards to.
                let ours = wnd_proc as Proc as usize as isize;
                let old = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours) };
                if old != 0 && old != ours {
                    CLASS_PROC.store(old, Ordering::Relaxed);
                }
            } else if code == HCBT_MINMAX
                && hwnd as isize == ROOT.load(Ordering::Relaxed)
                && changes_min_max((lparam & 0xffff) as i32)
            {
                // Non-zero refuses the operation.
                return 1;
            }
        }
        // SAFETY: passing the hook call on unchanged.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }

    /// Whether the mouse is on a drag source of window `hwnd` (its client area and the pointer in
    /// physical screen pixels; the process is per-monitor DPI aware).
    fn press_on_drag_source(hwnd: HWND) -> bool {
        let mut c = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let mut origin = POINT { x: 0, y: 0 };
        let mut cursor = POINT { x: 0, y: 0 };
        // SAFETY: plain queries on a live window of this thread into valid local structures.
        let ok = unsafe {
            GetClientRect(hwnd, &mut c) != 0
                && ClientToScreen(hwnd, &mut origin) != 0
                && GetCursorPos(&mut cursor) != 0
        };
        if !ok {
            return false;
        }
        let (x, y) = (origin.x as f32, origin.y as f32);
        let client = eframe::egui::Rect::from_min_max(
            eframe::egui::pos2(x, y),
            eframe::egui::pos2(x + c.right as f32, y + c.bottom as f32),
        );
        let at = eframe::egui::pos2(cursor.x as f32, cursor.y as f32);
        crate::dragsource::no_activate_at(client, at)
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let root = hwnd as isize == ROOT.load(Ordering::Relaxed);
        let next = class_proc();
        // SAFETY (all blocks below): `lparam` points to the structure Windows documents for the
        // message, valid for the duration of the call; `next` is winit's window procedure.
        match msg {
            WM_WINDOWPOSCHANGING if lparam != 0 => {
                let lim = current_limits();
                let wp = lparam as *mut WINDOWPOS;
                let guard = |wp: *mut WINDOWPOS| unsafe {
                    let c = guard_pos(
                        PosChange {
                            flags: (*wp).flags,
                            cx: (*wp).cx,
                            cy: (*wp).cy,
                        },
                        root,
                        lim,
                    );
                    (*wp).flags = c.flags;
                    (*wp).cx = c.cx;
                    (*wp).cy = c.cy;
                };
                guard(wp);
                let r = unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) };
                // winit may adjust the position for full screen: check once more.
                guard(wp);
                r
            }
            WM_GETMINMAXINFO if lparam != 0 => {
                let lim = current_limits();
                let r = unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) };
                let mmi = lparam as *mut MINMAXINFO;
                unsafe {
                    (*mmi).ptMaxSize.x = clamp_max((*mmi).ptMaxSize.x, lim.w);
                    (*mmi).ptMaxSize.y = clamp_max((*mmi).ptMaxSize.y, lim.h);
                    (*mmi).ptMaxTrackSize.x = clamp_max((*mmi).ptMaxTrackSize.x, lim.w);
                    (*mmi).ptMaxTrackSize.y = clamp_max((*mmi).ptMaxTrackSize.y, lim.h);
                }
                r
            }
            WM_NCCALCSIZE if wparam != 0 && lparam != 0 && !root => {
                let params = lparam as *mut NCCALCSIZE_PARAMS;
                // The proposed window rectangle, before winit changes it into the client area.
                let proposed = unsafe { (*params).rgrc[0] };
                let r = unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) };
                let client = unsafe { (*params).rgrc[0] };
                let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
                // Only a window without a sizing frame can be in full screen.
                let monitor = if style & WS_SIZEBOX == 0 {
                    monitor_rect(&proposed)
                } else {
                    None
                };
                let c = nc_client(screen_rect(proposed), screen_rect(client), style, monitor);
                unsafe {
                    (*params).rgrc[0] = RECT {
                        left: c.left,
                        top: c.top,
                        right: c.right,
                        bottom: c.bottom,
                    };
                }
                r
            }
            WM_NCHITTEST if !root => {
                let r = unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) };
                if r == HTCLIENT as LRESULT {
                    edge_hit(hwnd, lparam).unwrap_or(r)
                } else {
                    r
                }
            }
            WM_CREATE => {
                let r = unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) };
                round_corners(hwnd);
                NEW_WINDOW.store(true, Ordering::Relaxed);
                r
            }
            WM_ERASEBKGND if wparam != 0 => {
                erase(hwnd, wparam as HDC);
                1
            }
            // Monitors came, went or changed their resolution (sent to every top-level window): the RDP
            // full screen of a detached block ends (rdpfull.rs).
            WM_DISPLAYCHANGE => {
                crate::rdpfull::note_display_change();
                // A frame of this window looks at it soon (an idle window would draw none).
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) }
            }
            // A left press on a block header or tab of an inactive window leaves it where it is,
            // so that a block can be dragged onto a window in front of it (dragsource.rs).
            WM_MOUSEACTIVATE
                if !root
                    && (lparam & 0xFFFF) as u32 == HTCLIENT
                    && ((lparam >> 16) & 0xFFFF) as u32 == WM_LBUTTONDOWN
                    && press_on_drag_source(hwnd) =>
            {
                MA_NOACTIVATE as LRESULT
            }
            WM_KILLFOCUS => {
                // A focused RDP block releases its keys in the session at once (rdpkeys.rs).
                crate::rdpkeys::focus_lost(hwnd as isize);
                unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) }
            }
            // The RDP server's pointer over an RDP image (rdpcursor.rs).
            WM_SETCURSOR => crate::rdpcursor::on_set_cursor(hwnd, lparam)
                .unwrap_or_else(|| unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) }),
            WM_STYLECHANGING if root && wparam as i32 == GWL_EXSTYLE && lparam != 0 => {
                let ss = lparam as *mut STYLESTRUCT;
                unsafe {
                    (*ss).styleNew = crate::rootwin::root_ex_style((*ss).styleNew);
                    CallWindowProcW(next, hwnd, msg, wparam, lparam)
                }
            }
            _ => crate::rdpcursor::on_message(hwnd, msg, wparam, lparam)
                .unwrap_or_else(|| unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) }),
        }
    }
}

/// Elsewhere (Linux) there is no window procedure to hook: every session window gets the limits
/// as its maximum inner size ([`max_inner_size`]), which X11 window managers (size hints) and
/// Wayland compositors (`xdg_toplevel.set_max_size`) apply to maximizing and sizing. The GPU
/// error handler (errlog.rs) still keeps a surface that is too large from ending the program.
#[cfg(not(windows))]
mod imp {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::MIN_MAX_SIDE;

    pub(super) static MAX_SIDE: AtomicU32 = AtomicU32::new(MIN_MAX_SIDE);

    pub fn install() {}
    pub fn attach(cc: &eframe::CreationContext<'_>) {
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            let max = rs.device.limits().max_texture_dimension_2d;
            MAX_SIDE.store(max.max(1), Ordering::Relaxed);
        }
    }
    pub fn set_glass(_opaque: bool, _surface_rgb: [u8; 3], _acrylic: bool) {}

    /// The size of all monitors together (pixels; 0 = unknown), asked at most every few seconds
    /// (the builder of every window asks every frame).
    #[cfg(target_os = "linux")]
    pub(super) fn screen_size() -> (i32, i32) {
        use std::cell::Cell;
        use std::time::{Duration, Instant};
        thread_local! {
            static CACHE: Cell<Option<(Instant, (i32, i32))>> = const { Cell::new(None) };
        }
        if !crate::winsys::is_x11() {
            return (0, 0);
        }
        let now = Instant::now();
        if let Some((at, size)) = CACHE.get()
            && now.duration_since(at) < Duration::from_secs(3)
        {
            return size;
        }
        let size = super::screen_extent(&crate::x11::monitors());
        CACHE.set(Some((now, size)));
        size
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn screen_size() -> (i32, i32) {
        (0, 0)
    }
}

/// Width and height of the box around all monitors (pixels; 0 without monitors).
#[cfg_attr(windows, allow(dead_code))]
fn screen_extent(monitors: &[eframe::egui::Rect]) -> (i32, i32) {
    let Some(all) = monitors.iter().copied().reduce(|a, b| a.union(b)) else {
        return (0, 0);
    };
    (all.width().round() as i32, all.height().round() as i32)
}

/// The largest inner size (points) for a window drawn with `ppp` pixels per point: the GPU limit
/// and the size of all monitors plus a margin, as on Windows.
#[cfg_attr(windows, allow(dead_code))]
fn max_inner_points(lim: Limits, ppp: f32) -> eframe::egui::Vec2 {
    let ppp = if ppp.is_finite() && ppp > 0.0 {
        ppp
    } else {
        1.0
    };
    // Rounded down, so that points × ppp never ends above the limit.
    eframe::egui::vec2(
        (lim.w as f32 / ppp).floor().max(1.0),
        (lim.h as f32 / ppp).floor().max(1.0),
    )
}

/// The maximum inner size of a session window now (points; Linux, see `imp`).
#[cfg(not(windows))]
pub fn max_inner_size(ppp: f32) -> eframe::egui::Vec2 {
    let (w, h) = imp::screen_size();
    let lim = limits(
        imp::MAX_SIDE.load(std::sync::atomic::Ordering::Relaxed),
        w,
        h,
    );
    max_inner_points(lim, ppp)
}

/// Before eframe creates its windows: guard every window of this thread from creation on.
pub fn install() {
    imp::install();
}

/// The translucency state of glass.rs for all session windows (every frame; only changes and
/// new windows cost anything): opaque background (and the colour of the window base), Acrylic
/// backdrop (only `true` where Windows supports it).
pub fn set_glass(opaque: bool, surface_rgb: [u8; 3], acrylic: bool) {
    imp::set_glass(opaque, surface_rgb, acrylic);
}

/// Once eframe has created the root window and the GPU device: the real GPU limit, and the
/// root window becomes fixed.
pub fn attach(cc: &eframe::CreationContext<'_>) {
    imp::attach(cc);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(flags: u32, cx: i32, cy: i32) -> PosChange {
        PosChange { flags, cx, cy }
    }

    const TEX: Limits = Limits { w: 8192, h: 8192 };

    #[test]
    fn limits_follow_the_gpu_and_the_screens() {
        // One 4K monitor, DX12 limit: the screen (plus margin) decides.
        assert_eq!(limits(16_384, 3840, 2160), Limits { w: 4352, h: 2672 });
        // Three 4K monitors side by side: still within the GPU limit.
        assert_eq!(limits(16_384, 11_520, 2160).w, 12_032);
        // The GPU limit when it is smaller, or when the screen is unknown.
        assert_eq!(limits(8192, 11_520, 2160), Limits { w: 8192, h: 2672 });
        assert_eq!(limits(8192, 0, 0), TEX);
        // No overflow at the extremes.
        assert_eq!(limits(u32::MAX, i32::MAX, 1).w, i32::MAX);
    }

    #[test]
    fn session_window_minimum_is_never_above_the_maximum() {
        use crate::window::{MIN_INNER_SIZE, min_for_max};
        for ppp in [1.0, 2.0, 4.0] {
            for lim in [
                limits(16_384, 3840, 2160),
                limits(8192, 0, 0),
                limits(2048, 1280, 720),
            ] {
                let max = max_inner_points(lim, ppp);
                let min = min_for_max(MIN_INNER_SIZE, max);
                // winit under Wayland raises the minimum to at least 2x1.
                assert!(
                    min.x.max(2.0) <= max.x && min.y.max(1.0) <= max.y,
                    "{ppp} {max:?}"
                );
                assert!(min.x <= MIN_INNER_SIZE[0] && min.y <= MIN_INNER_SIZE[1]);
            }
        }
        // A maximum below the usual minimum lowers the minimum.
        let m = min_for_max(MIN_INNER_SIZE, eframe::egui::vec2(250.0, 900.0));
        assert_eq!((m.x, m.y), (250.0, 200.0));
    }

    #[test]
    fn the_maximum_inner_size_is_the_limit_in_points() {
        use eframe::egui::{Rect, pos2, vec2};
        // 16384 px at 1.5 pixels per point: rounded down, never above the limit in pixels.
        let p = max_inner_points(limits(16_384, 0, 0), 1.5);
        assert_eq!(p, vec2(10_922.0, 10_922.0));
        assert!(p.x * 1.5 <= 16_384.0);
        // The monitors decide when they are smaller; an unknown scale counts as 1.
        assert_eq!(
            max_inner_points(limits(16_384, 3840, 2160), 2.0),
            vec2(2176.0, 1336.0)
        );
        assert_eq!(max_inner_points(TEX, 0.0), vec2(8192.0, 8192.0));
        assert_eq!(max_inner_points(TEX, f32::NAN), vec2(8192.0, 8192.0));
        // The box around all monitors.
        let m = [
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1080.0)),
            Rect::from_min_max(pos2(1920.0, -200.0), pos2(4480.0, 1240.0)),
        ];
        assert_eq!(screen_extent(&m), (4480, 1440));
        assert_eq!(screen_extent(&[]), (0, 0));
    }

    #[test]
    fn window_sides_are_clamped() {
        // The size of the crash and other out-of-range values.
        assert_eq!(
            guard_pos(change(0, 1278, 32711), false, TEX),
            change(0, 1278, 8192)
        );
        let screen = limits(16_384, 3840, 2160);
        assert_eq!(
            guard_pos(change(0, 20_000, 20_000), false, screen),
            change(0, 4352, 2672)
        );
        assert_eq!(guard_pos(change(0, -57, -1), false, TEX), change(0, 0, 0));
        assert_eq!(guard_pos(change(0, 0, 0), false, TEX), change(0, 0, 0));
        assert_eq!(guard_pos(change(0, 1, 1), false, TEX), change(0, 1, 1));
        assert_eq!(
            guard_pos(change(0, 8192, 8192), false, TEX),
            change(0, 8192, 8192)
        );
        // With SWP_NOSIZE, cx/cy are meaningless and stay as they are.
        assert_eq!(
            guard_pos(change(SWP_NOSIZE, 99_999, 0), false, TEX),
            change(SWP_NOSIZE, 99_999, 0)
        );
    }

    #[test]
    fn the_root_window_stays_where_and_as_it_is() {
        let c = guard_pos(change(SWP_HIDEWINDOW, 1278, 32711), true, TEX);
        let fixed = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        assert_eq!(c.flags & fixed, fixed);
        assert_eq!(c.flags & SWP_HIDEWINDOW, 0);
        // Other flags (z-order, frame changes) pass.
        let c = guard_pos(change(0x0020, 0, 0), true, TEX);
        assert_eq!(c.flags & 0x0020, 0x0020);
    }

    #[test]
    fn max_sizes_and_show_commands() {
        assert_eq!(clamp_max(40_000, 4352), 4352);
        assert_eq!(clamp_max(3840, 4352), 3840);
        assert_eq!(clamp_max(-1, 4352), 0);
        for cmd in [2, 3, 6, 7, 11] {
            assert!(changes_min_max(cmd), "{cmd}");
        }
        // SW_HIDE, SW_SHOWNORMAL, SW_SHOWNOACTIVATE, SW_SHOW, SW_SHOWNA, SW_RESTORE
        for cmd in [0, 1, 4, 5, 8, 9] {
            assert!(!changes_min_max(cmd), "{cmd}");
        }
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> ScreenRect {
        ScreenRect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Measured on Windows 11: 3840×2160 monitor, taskbar on the right (72 px).
    #[test]
    fn full_screen_from_maximized_gets_the_whole_monitor() {
        let monitor = rect(0, 0, 3840, 2160);
        let work = rect(0, 0, 3768, 2160);
        // winit styles of a maximized undecorated window and of the same window in full screen.
        let maximized_style = 0x17CF_0000;
        let full_screen_style = 0x1700_0000;
        // Full screen from maximized: winit's work area is replaced by the whole monitor.
        assert_eq!(
            nc_client(monitor, work, full_screen_style, Some(monitor)),
            monitor
        );
        // Maximized: the window hangs over the monitor edge by its frame; winit's work area stays.
        let max_window = rect(-11, -11, 3779, 2171);
        assert_eq!(
            nc_client(max_window, work, maximized_style, Some(monitor)),
            work
        );
        // Back from full screen: still over the whole monitor, but with the frame styles again –
        // the taskbar must not cover the content.
        assert_eq!(
            nc_client(monitor, work, maximized_style, Some(monitor)),
            work
        );
        // Entering full screen: styles already changed, window not moved yet.
        assert_eq!(
            nc_client(max_window, work, full_screen_style, Some(monitor)),
            work
        );
        // No monitor under the window: winit's answer.
        assert_eq!(nc_client(monitor, work, full_screen_style, None), work);
    }

    /// Full screen from a normal (not maximized) window, measured on Windows 11 (2018×1160,
    /// style 0x1600_0000 in full screen): winit shifted the client area of the undecorated window
    /// with a shadow down by one pixel (client origin 0,1).
    #[test]
    fn full_screen_from_a_normal_window_covers_the_top_row() {
        let monitor = rect(0, 0, 2018, 1160);
        let shadow = rect(0, 1, 2018, 1161);
        let normal_style = 0x16CF_0000;
        let full_screen_style = 0x1600_0000;
        // In full screen the client area is the whole monitor, top row included.
        assert_eq!(
            nc_client(monitor, shadow, full_screen_style, Some(monitor)),
            monitor
        );
        // A normal window keeps winit's shadow trick, also when it happens to cover the monitor.
        assert_eq!(
            nc_client(monitor, shadow, normal_style, Some(monitor)),
            shadow
        );
        // A window without a frame that does not cover its monitor (e.g. on the way into full
        // screen): winit's answer.
        let small = rect(100, 100, 900, 700);
        let small_shadow = rect(100, 101, 900, 701);
        assert_eq!(
            nc_client(small, small_shadow, full_screen_style, Some(monitor)),
            small_shadow
        );
    }

    /// Second monitor left of the primary one, with an offset origin (1920×1080, 48 px taskbar).
    #[test]
    fn full_screen_on_a_monitor_with_an_offset_origin() {
        let monitor = rect(-2560, 6, -640, 1086);
        let work = rect(-2560, 6, -688, 1086);
        assert_eq!(
            nc_client(monitor, work, 0x1700_0000, Some(monitor)),
            monitor
        );
        // Another monitor's rectangle never matches.
        assert_eq!(
            nc_client(monitor, work, 0x1700_0000, Some(rect(0, 0, 3840, 2160))),
            work
        );
    }
}
