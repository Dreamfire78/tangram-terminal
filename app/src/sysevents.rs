//! Events of the system that make a dropped connection worth trying again at once
//! ("Wiederverbinden"): the return from sleep and a change of the network. Durable blocks that wait for their
//! next attempt then try now instead of waiting out the backoff.
//!
//! - Windows: `PowerRegisterSuspendResumeNotification` (callback, no window needed; `PBT_APMRESUMEAUTOMATIC` /
//!   `PBT_APMRESUMESUSPEND`) and `NotifyIpInterfaceChange` (any interface added, removed or changed). Both call
//!   back on a thread of the system's pool; the callbacks only count and wake the window.
//! - Linux: logind's `PrepareForSleep(false)` on the system bus (one thread with its own D-Bus connection) and an
//!   rtnetlink socket (`RTMGRP_LINK`, IPv4 and IPv6 addresses; one thread blocked in `recv`). Both threads are
//!   started on first use and never touch the UI thread; if the system bus, logind or netlink is not there, a
//!   line goes to stderr once and that event source stays silent. `TANGRAM_SYSEVENTS_TRACE=1` prints every event.
//! - Other systems: nothing.
//!
//! The registrations live as long as the program. [`SystemEvents::inject`] plays an event for tests.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Wakes the program's window.
pub(crate) type Waker = Arc<dyn Fn() + Send + Sync>;

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SystemEvent {
    /// Back from sleep or hibernation.
    Resumed,
    /// A network interface or address changed.
    NetworkChanged,
}

/// Counts events; the program reads them once per frame with [`SystemEvents::take`].
pub(crate) struct SystemEvents {
    resumed: AtomicU64,
    network: AtomicU64,
    seen: [AtomicU64; 2],
    waker: OnceLock<Waker>,
}

impl SystemEvents {
    fn new() -> Self {
        Self {
            resumed: AtomicU64::new(0),
            network: AtomicU64::new(0),
            seen: [AtomicU64::new(0), AtomicU64::new(0)],
            waker: OnceLock::new(),
        }
    }

    /// The events of this process, registered with the system on first use (once; later wakers are ignored).
    pub(crate) fn start(waker: Waker) -> &'static SystemEvents {
        static EVENTS: OnceLock<SystemEvents> = OnceLock::new();
        let ev = EVENTS.get_or_init(SystemEvents::new);
        if ev.waker.set(waker).is_ok() {
            platform::register(ev);
        }
        ev
    }

    /// Something happened (from the system's callbacks, or a test).
    #[cfg_attr(not(any(windows, target_os = "linux", test)), allow(dead_code))]
    pub(crate) fn inject(&self, e: SystemEvent) {
        match e {
            SystemEvent::Resumed => self.resumed.fetch_add(1, Ordering::AcqRel),
            SystemEvent::NetworkChanged => self.network.fetch_add(1, Ordering::AcqRel),
        };
        if let Some(w) = self.waker.get() {
            w();
        }
    }

    /// The event since the last call (a return from sleep wins over a network change; several count once).
    pub(crate) fn take(&self) -> Option<SystemEvent> {
        let r = self.resumed.load(Ordering::Acquire);
        let n = self.network.load(Ordering::Acquire);
        let r_new = self.seen[0].swap(r, Ordering::AcqRel) != r;
        let n_new = self.seen[1].swap(n, Ordering::AcqRel) != n;
        if r_new {
            Some(SystemEvent::Resumed)
        } else if n_new {
            Some(SystemEvent::NetworkChanged)
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::new()
    }
}

#[cfg(windows)]
mod platform {
    use super::{SystemEvent, SystemEvents};
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange,
    };
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;
    use windows_sys::Win32::System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
    };

    /// The events of the process (set once, before the callbacks are registered).
    static TARGET: std::sync::OnceLock<&'static SystemEvents> = std::sync::OnceLock::new();
    /// Results of the two registrations (`ERROR_SUCCESS` = 0 each), for the test.
    pub(super) static REGISTERED: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();

    unsafe extern "system" fn on_power(
        _ctx: *const c_void,
        kind: u32,
        _setting: *const c_void,
    ) -> u32 {
        if (kind == PBT_APMRESUMEAUTOMATIC || kind == PBT_APMRESUMESUSPEND)
            && let Some(ev) = TARGET.get()
        {
            ev.inject(SystemEvent::Resumed);
        }
        ERROR_SUCCESS
    }

    unsafe extern "system" fn on_interface(
        _ctx: *const c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        if let Some(ev) = TARGET.get() {
            ev.inject(SystemEvent::NetworkChanged);
        }
    }

    pub(super) fn register(ev: &'static SystemEvents) {
        if TARGET.set(ev).is_err() {
            return;
        }
        // Read by the system for as long as the registration lives (the whole program).
        let params: &'static mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS =
            Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(on_power),
                Context: std::ptr::null_mut(),
            }));
        let mut power: *mut c_void = std::ptr::null_mut();
        // SAFETY: with DEVICE_NOTIFY_CALLBACK the recipient is a pointer to the parameters, which live forever;
        // the handle is written by the call. A failure only means no event.
        let p = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                std::ptr::from_mut(params).cast::<c_void>() as HANDLE,
                &mut power,
            )
        };
        let mut net: HANDLE = std::ptr::null_mut();
        // SAFETY: valid callback without context; no initial notification; the handle is written by the call.
        let n = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(on_interface),
                std::ptr::null(),
                false,
                &mut net,
            )
        };
        let _ = REGISTERED.set((p, n));
    }
}

#[cfg(target_os = "linux")]
#[path = "sysevents_linux.rs"]
pub(crate) mod platform;

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub(super) fn register(_ev: &'static super::SystemEvents) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The system accepts both registrations (the callbacks themselves are tested by injecting events).
    #[cfg(windows)]
    #[test]
    fn windows_accepts_the_registrations() {
        SystemEvents::start(Arc::new(|| {}));
        assert_eq!(platform::REGISTERED.get(), Some(&(0, 0)));
    }

    #[test]
    fn events_count_once_and_resume_wins() {
        let ev = SystemEvents::for_test();
        assert_eq!(ev.take(), None);
        ev.inject(SystemEvent::NetworkChanged);
        ev.inject(SystemEvent::NetworkChanged);
        assert_eq!(ev.take(), Some(SystemEvent::NetworkChanged));
        assert_eq!(ev.take(), None, "several count once");
        ev.inject(SystemEvent::NetworkChanged);
        ev.inject(SystemEvent::Resumed);
        assert_eq!(ev.take(), Some(SystemEvent::Resumed));
        assert_eq!(ev.take(), None);
    }
}
