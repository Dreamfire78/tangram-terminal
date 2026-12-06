//! The system keys of a focused RDP block on Linux (Super, Alt+Tab, Alt+Esc, Ctrl+Esc and the desktop's other
//! shortcuts): while the key capture of `rdpkeys.rs` is armed they go to the remote session, as far as the desktop
//! allows it.
//!
//! - **X11** (also Xwayland): an active keyboard grab (`XGrabKeyboard`) on the captured window, over winit's own
//!   Xlib connection. The keys keep coming to winit (owner events), the window manager's passive grabs (Alt+Tab,
//!   Super) no longer fire. Only the window that has the input focus is grabbed (`XGetInputFocus`): grabbing
//!   another one would move the focus, and winit would report that as a focus change of its own.
//! - **Wayland**: a `zwp_keyboard_shortcuts_inhibitor_v1` for the window's surface, when the compositor offers
//!   the global (checked at run time; GNOME asks the user once). Otherwise the keys stay with the desktop, noted
//!   once on stderr.
//!
//! Giving the keys back: when the capture ends (focus to another block, a dialog, the session disconnected) and
//! at once when the window loses the keyboard focus (`rdpkeys.rs` hook). A grab never outlives the program: the
//! X server ends it when the window is unmapped or destroyed or the connection closes (exit, crash, kill), the
//! compositor ends an inhibitor when the surface loses the focus or goes away. Nothing here runs on drop: at exit
//! winit may have closed the display already.

// The rules are used by the Linux capture; elsewhere only the tests use them.
#![cfg_attr(not(unix), allow(dead_code))]

use std::time::{Duration, Instant};

/// The result of trying to take the system keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Take {
    Taken,
    /// Not now (another program holds a grab, the window is not focused or mapped yet): try again later.
    Retry,
    /// Not possible on this desktop (no inhibitor protocol): never again for this capture.
    Never,
}

/// A way of taking the system keys for one window.
pub(crate) trait Backend {
    fn take(&mut self) -> Take;
    fn release(&mut self);
    /// Whether the desktop's own shortcuts are off now (X11: grabbed; Wayland: the compositor said so).
    fn active(&mut self) -> bool;
}

impl<B: Backend + ?Sized> Backend for Box<B> {
    fn take(&mut self) -> Take {
        (**self).take()
    }
    fn release(&mut self) {
        (**self).release();
    }
    fn active(&mut self) -> bool {
        (**self).active()
    }
}

/// How long a failed take waits before the next try (every window frame asks while the capture is armed).
pub(crate) const RETRY: Duration = Duration::from_millis(500);

/// The system keys of one capture: taken at most once at a time, given back exactly once.
pub(crate) struct SysKeys<B: Backend> {
    backend: B,
    held: bool,
    never: bool,
    next_try: Option<Instant>,
}

impl<B: Backend> SysKeys<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            held: false,
            never: false,
            next_try: None,
        }
    }

    /// The capture is armed (on arming and every frame after): takes the keys, retries a failed take now and
    /// then.
    pub fn want(&mut self, now: Instant) {
        if self.held || self.never || self.next_try.is_some_and(|t| now < t) {
            return;
        }
        match self.backend.take() {
            Take::Taken => {
                self.held = true;
                self.next_try = None;
            }
            Take::Retry => self.next_try = Some(now + RETRY),
            Take::Never => self.never = true,
        }
    }

    /// The capture ends: gives the keys back if they were taken.
    pub fn release(&mut self) {
        if std::mem::take(&mut self.held) {
            self.backend.release();
        }
    }

    /// Whether system keys reach the window now instead of the desktop.
    pub fn active(&mut self) -> bool {
        self.held && self.backend.active()
    }

    #[cfg(test)]
    pub fn held(&self) -> bool {
        self.held
    }
}

#[cfg(unix)]
pub(crate) use imp::{Handles, lock_keys, new_backend, x11_rules_names};

#[cfg(unix)]
mod imp {
    use std::cell::RefCell;
    use std::ffi::{c_int, c_uint, c_ulong, c_void};
    use std::sync::OnceLock;

    use tangram_rdp::LockKeys;
    use wayland_client::backend::{Backend as WlBackend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{
        wl_registry::WlRegistry, wl_seat::WlSeat, wl_surface::WlSurface,
    };
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Manager,
        zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1 as Inhibitor},
    };
    use x11_dl::xlib::{self, Xlib};

    use super::{Backend, Take};
    use crate::rdptrace::rdp_trace;

    /// The window system handles of a winit window.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Handles {
        X11 {
            display: *mut c_void,
            window: c_ulong,
        },
        Wayland {
            display: *mut c_void,
            surface: *mut c_void,
        },
        Other,
    }

    /// libX11, loaded at run time (winit loads it the same way); `None` if it cannot be loaded.
    fn xlib() -> Option<&'static Xlib> {
        static XLIB: OnceLock<Option<Xlib>> = OnceLock::new();
        XLIB.get_or_init(|| Xlib::open().ok()).as_ref()
    }

    /// The backend for a window: X11 grab, Wayland inhibitor, or nothing.
    pub(crate) fn new_backend(h: Handles) -> Box<dyn Backend> {
        match h {
            Handles::X11 { display, window } if !display.is_null() => match xlib() {
                Some(x) => Box::new(Grab {
                    x,
                    display: display.cast(),
                    window,
                }),
                None => Box::new(Nothing),
            },
            Handles::Wayland { display, surface } if !display.is_null() && !surface.is_null() => {
                Box::new(Inhibit {
                    display,
                    surface,
                    inhibitor: None,
                })
            }
            _ => Box::new(Nothing),
        }
    }

    struct Nothing;

    impl Backend for Nothing {
        fn take(&mut self) -> Take {
            Take::Never
        }
        fn release(&mut self) {}
        fn active(&mut self) -> bool {
            false
        }
    }

    // ---------------------------------------------------------------------------------------------
    // X11
    // ---------------------------------------------------------------------------------------------

    struct Grab {
        x: &'static Xlib,
        display: *mut xlib::Display,
        window: c_ulong,
    }

    impl Backend for Grab {
        fn take(&mut self) -> Take {
            let mut focus: c_ulong = 0;
            let mut revert: c_int = 0;
            // SAFETY: `display` is winit's open Xlib connection (it lives as long as the window, which is
            // focused now); Xlib is thread-safe (winit calls XInitThreads) and this runs on the UI thread.
            unsafe { (self.x.XGetInputFocus)(self.display, &mut focus, &mut revert) };
            if focus != self.window {
                rdp_trace!(
                    "x11 grab: focus {focus:#x} is not the window {:#x}",
                    self.window
                );
                return Take::Retry;
            }
            // SAFETY: as above; `window` is the focused window of this connection.
            let r = unsafe {
                let r = (self.x.XGrabKeyboard)(
                    self.display,
                    self.window,
                    xlib::True,
                    xlib::GrabModeAsync,
                    xlib::GrabModeAsync,
                    xlib::CurrentTime,
                );
                (self.x.XFlush)(self.display);
                r
            };
            rdp_trace!("x11 grab: XGrabKeyboard -> {r}");
            if r == xlib::GrabSuccess {
                Take::Taken
            } else {
                Take::Retry
            }
        }

        fn release(&mut self) {
            // SAFETY: as in `take`; ungrabbing without a grab of this client does nothing.
            unsafe {
                (self.x.XUngrabKeyboard)(self.display, xlib::CurrentTime);
                (self.x.XFlush)(self.display);
            }
            rdp_trace!("x11 grab: released");
        }

        fn active(&mut self) -> bool {
            true
        }
    }

    /// Caps, Num and Scroll Lock of the X server's keyboard (`None`: not on X11 or not available).
    pub(crate) fn lock_keys(h: Handles) -> Option<LockKeys> {
        let Handles::X11 { display, .. } = h else {
            return None;
        };
        let x = xlib()?;
        if display.is_null() {
            return None;
        }
        let display: *mut xlib::Display = display.cast();
        let on = |name: &std::ffi::CStr| -> Option<bool> {
            // SAFETY: winit's open connection (see `Grab::take`); the out pointers are valid.
            unsafe {
                let atom = (x.XInternAtom)(display, name.as_ptr(), xlib::True);
                if atom == 0 {
                    return None;
                }
                let mut state: c_int = 0;
                let found = (x.XkbGetNamedIndicator)(
                    display,
                    atom,
                    std::ptr::null_mut(),
                    &mut state,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                (found != 0).then_some(state != 0)
            }
        };
        Some(LockKeys {
            caps_lock: on(c"Caps Lock")?,
            num_lock: on(c"Num Lock").unwrap_or(false),
            scroll_lock: on(c"Scroll Lock").unwrap_or(false),
            kana_lock: false,
        })
    }

    /// The layout of the X server's keyboard (`_XKB_RULES_NAMES`, active group), over a short connection of
    /// its own (`DISPLAY`).
    pub(crate) fn x11_rules_names() -> Option<crate::kbdlayout::Xkb> {
        let x = xlib()?;
        // SAFETY: a connection of our own, closed below; every out pointer is valid; the property data is
        // copied before XFree.
        unsafe {
            let dpy = (x.XOpenDisplay)(std::ptr::null());
            if dpy.is_null() {
                return None;
            }
            let mut result = None;
            let atom = (x.XInternAtom)(dpy, c"_XKB_RULES_NAMES".as_ptr(), xlib::True);
            if atom != 0 {
                let root = (x.XDefaultRootWindow)(dpy);
                let mut ty: c_ulong = 0;
                let mut format: c_int = 0;
                let mut items: c_ulong = 0;
                let mut after: c_ulong = 0;
                let mut data: *mut u8 = std::ptr::null_mut();
                let ok = (x.XGetWindowProperty)(
                    dpy,
                    root,
                    atom,
                    0,
                    1024,
                    xlib::False,
                    xlib::AnyPropertyType as c_ulong,
                    &mut ty,
                    &mut format,
                    &mut items,
                    &mut after,
                    &mut data,
                );
                if ok == xlib::Success as c_int && !data.is_null() {
                    if format == 8 {
                        let bytes = std::slice::from_raw_parts(data, items as usize).to_vec();
                        let mut state: xlib::XkbStateRec = std::mem::zeroed();
                        let group = if (x.XkbGetState)(dpy, XKB_USE_CORE_KBD, &mut state) == 0 {
                            usize::from(state.group)
                        } else {
                            0
                        };
                        result = crate::kbdlayout::rules_names(&bytes, group);
                    }
                    (x.XFree)(data.cast());
                }
            }
            (x.XCloseDisplay)(dpy);
            result
        }
    }

    /// `XkbUseCoreKbd`.
    const XKB_USE_CORE_KBD: c_uint = 0x0100;

    // ---------------------------------------------------------------------------------------------
    // Wayland
    // ---------------------------------------------------------------------------------------------

    /// Our own objects on winit's Wayland connection: an event queue, the inhibitor manager (if the compositor
    /// offers it) and a seat. Made once and never dropped (dropping would touch the display, which winit
    /// may have closed by then).
    struct Wl {
        conn: Connection,
        queue: EventQueue<WlState>,
        state: WlState,
        qh: QueueHandle<WlState>,
        manager: Option<Manager>,
        seat: Option<WlSeat>,
        display: *mut c_void,
    }

    #[derive(Default)]
    struct WlState {
        /// The compositor's last word on the inhibitor: shortcuts are off.
        active: bool,
    }

    thread_local! {
        static WL: RefCell<Option<&'static mut Wl>> = const { RefCell::new(None) };
    }

    impl Wl {
        fn new(display: *mut c_void) -> Option<Self> {
            // SAFETY: winit's `wl_display`, alive as long as its windows; the backend is a guest and never
            // closes it.
            let backend = unsafe { WlBackend::from_foreign_display(display.cast()) };
            let conn = Connection::from_backend(backend);
            let (globals, queue) = match registry_queue_init::<WlState>(&conn) {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("tangram: wayland registry not available: {e}");
                    return None;
                }
            };
            let qh = queue.handle();
            let manager = globals.bind::<Manager, _, _>(&qh, 1..=1, ()).ok();
            let seat = globals.bind::<WlSeat, _, _>(&qh, 1..=1, ()).ok();
            if manager.is_none() {
                eprintln!(
                    "tangram: the compositor offers no keyboard shortcuts inhibitor \
                     (zwp_keyboard_shortcuts_inhibit_manager_v1): system keys of RDP blocks stay with the desktop"
                );
            }
            Some(Self {
                conn,
                queue,
                state: WlState::default(),
                qh,
                manager,
                seat,
                display,
            })
        }

        /// Handles the events that arrived for our queue (winit reads the socket).
        fn dispatch(&mut self) {
            if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
                rdp_trace!("wayland dispatch failed: {e}");
            }
        }
    }

    /// Runs `f` with the Wayland objects for `display` (made on first use).
    fn with_wl<R>(display: *mut c_void, f: impl FnOnce(&mut Wl) -> R) -> Option<R> {
        WL.with(|w| {
            let mut w = w.try_borrow_mut().ok()?;
            if w.as_ref().is_none_or(|wl| wl.display != display) {
                // A second display would be another winit event loop; not the case in tangram.
                *w = Some(Box::leak(Box::new(Wl::new(display)?)));
            }
            w.as_deref_mut().map(f)
        })
    }

    struct Inhibit {
        display: *mut c_void,
        surface: *mut c_void,
        inhibitor: Option<Inhibitor>,
    }

    impl Backend for Inhibit {
        fn take(&mut self) -> Take {
            if self.inhibitor.is_some() {
                // Never two for one surface: that is a protocol error that ends the connection.
                return Take::Taken;
            }
            let surface_ptr = self.surface;
            let r = with_wl(self.display, |wl| {
                let (Some(manager), Some(seat)) = (&wl.manager, &wl.seat) else {
                    return Err(Take::Never);
                };
                // SAFETY: winit's `wl_surface` of the captured window, alive while the window is (the
                // inhibitor is destroyed when the capture ends; a destroyed surface makes it inert).
                let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface_ptr.cast()) }
                    .map_err(|_| Take::Never)?;
                let surface = WlSurface::from_id(&wl.conn, id).map_err(|_| Take::Never)?;
                wl.state.active = false;
                let inhibitor = manager.inhibit_shortcuts(&surface, seat, &wl.qh, ());
                let _ = wl.conn.flush();
                Ok(inhibitor)
            });
            match r {
                Some(Ok(i)) => {
                    rdp_trace!("wayland: shortcuts inhibitor created");
                    self.inhibitor = Some(i);
                    Take::Taken
                }
                Some(Err(t)) => t,
                None => Take::Never,
            }
        }

        fn release(&mut self) {
            if let Some(i) = self.inhibitor.take() {
                i.destroy();
                with_wl(self.display, |wl| {
                    wl.state.active = false;
                    let _ = wl.conn.flush();
                });
                rdp_trace!("wayland: shortcuts inhibitor destroyed");
            }
        }

        fn active(&mut self) -> bool {
            self.inhibitor.is_some()
                && with_wl(self.display, |wl| {
                    wl.dispatch();
                    wl.state.active
                })
                .unwrap_or(false)
        }
    }

    impl Dispatch<WlRegistry, GlobalListContents> for WlState {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlSeat, ()> for WlState {
        fn event(
            _: &mut Self,
            _: &WlSeat,
            _: <WlSeat as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<Manager, ()> for WlState {
        fn event(
            _: &mut Self,
            _: &Manager,
            _: <Manager as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<Inhibitor, ()> for WlState {
        fn event(
            state: &mut Self,
            _: &Inhibitor,
            event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => {
                    rdp_trace!("wayland: shortcuts inhibitor active");
                    state.active = true;
                }
                zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                    rdp_trace!("wayland: shortcuts inhibitor inactive");
                    state.active = false;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    /// A backend that records the calls and answers takes from a script.
    #[derive(Clone, Default)]
    struct Fake {
        log: Rc<RefCell<Vec<&'static str>>>,
        answers: Rc<RefCell<Vec<Take>>>,
    }

    impl Backend for Fake {
        fn take(&mut self) -> Take {
            self.log.borrow_mut().push("take");
            let mut a = self.answers.borrow_mut();
            if a.is_empty() {
                Take::Taken
            } else {
                a.remove(0)
            }
        }
        fn release(&mut self) {
            self.log.borrow_mut().push("release");
        }
        fn active(&mut self) -> bool {
            true
        }
    }

    fn log(f: &Fake) -> Vec<&'static str> {
        f.log.borrow().clone()
    }

    #[test]
    fn taken_once_while_armed_and_given_back_once() {
        let f = Fake::default();
        let mut k = SysKeys::new(f.clone());
        let t = Instant::now();
        assert!(!k.active());
        k.want(t);
        k.want(t + Duration::from_millis(16));
        k.want(t + Duration::from_secs(5));
        assert!(k.held() && k.active());
        k.release();
        k.release();
        assert!(!k.held() && !k.active());
        assert_eq!(log(&f), ["take", "release"]);
    }

    #[test]
    fn nothing_to_give_back_without_a_take() {
        let f = Fake::default();
        let mut k = SysKeys::new(f.clone());
        k.release();
        assert!(log(&f).is_empty());
    }

    #[test]
    fn a_failed_take_is_retried_after_a_pause() {
        let f = Fake::default();
        f.answers.borrow_mut().push(Take::Retry);
        let mut k = SysKeys::new(f.clone());
        let t = Instant::now();
        k.want(t);
        assert!(!k.held());
        k.want(t + Duration::from_millis(100));
        assert_eq!(log(&f), ["take"]);
        k.want(t + RETRY);
        assert!(k.held());
        assert_eq!(log(&f), ["take", "take"]);
        // A failed take has nothing to give back.
        let g = Fake::default();
        g.answers.borrow_mut().push(Take::Retry);
        let mut k = SysKeys::new(g.clone());
        k.want(t);
        k.release();
        assert_eq!(log(&g), ["take"]);
    }

    #[test]
    fn an_unsupported_desktop_is_asked_once() {
        let f = Fake::default();
        f.answers.borrow_mut().push(Take::Never);
        let mut k = SysKeys::new(f.clone());
        let t = Instant::now();
        k.want(t);
        k.want(t + Duration::from_secs(10));
        k.release();
        assert!(!k.active());
        assert_eq!(log(&f), ["take"]);
    }
}
