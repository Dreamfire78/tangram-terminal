//! Short waits of the UI thread that end as soon as the user acts or new work arrives.
//!
//! On a software adapter a frame that need not be drawn keeps the refresh pace: the UI thread
//! waits until 1/60 s after the previous paint call (egui-wgpu patch, `tangram_skip::pace`), or
//! repaint requests without visible change would spin. A plain sleep would hold up whatever
//! arrives meanwhile – a key, a click, terminal output (the echo of a typed key). [`wait`] ends
//! early instead:
//!
//! - on keyboard or mouse button input in the thread's message queue (Windows; the mouse wheel
//!   presumably counts as a button there, not verified), and
//! - when [`wake`] is called (terminal output and other wake-ups from background threads).
//!
//! Pointer movement does not end a wait: the frames it causes are mostly the ones being paced.

use std::time::Duration;

/// Background work has news for the UI (terminal output, …): a running [`wait`] ends now, and so
/// does every later one until the next [`begin_frame`] (the news is handled by the next frame,
/// nothing may hold that frame up).
pub(crate) fn wake() {
    imp::wake();
}

/// Start of a root frame: news from before is handled by this frame, so it does not cut a
/// later wait short.
pub(crate) fn begin_frame() {
    imp::reset();
}

/// Waits up to `d` on the UI thread; ends early on input or [`wake`] (see the module docs).
pub(crate) fn wait(d: Duration) {
    if !d.is_zero() {
        imp::wait(d);
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::OnceLock;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CancelWaitableTimer, CreateEventW,
        CreateWaitableTimerExW, ResetEvent, SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_KEY, QS_MOUSEBUTTON,
    };

    /// A kernel handle shared between threads (events may be signalled from any thread).
    struct Handle(HANDLE);
    // SAFETY: event handles may be used from any thread.
    unsafe impl Send for Handle {}
    // SAFETY: as above; the handle itself is never changed.
    unsafe impl Sync for Handle {}

    /// Manual-reset event for [`super::wake`], reset by [`reset`]; `None` if it could not be
    /// created.
    fn event() -> Option<HANDLE> {
        static EVENT: OnceLock<Option<Handle>> = OnceLock::new();
        EVENT
            .get_or_init(|| {
                // SAFETY: no security attributes, no name; manual reset, not signalled.
                let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
                (!h.is_null()).then_some(Handle(h))
            })
            .as_ref()
            .map(|h| h.0)
    }

    thread_local! {
        /// High-resolution waitable timer of the waiting thread (the UI thread); a timeout of
        /// `MsgWaitForMultipleObjectsEx` itself would be rounded to the system tick (~16 ms).
        static TIMER: Option<Handle> = {
            // SAFETY: no attributes, no name; the flag asks for a high-resolution timer.
            let h = unsafe {
                CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            };
            (!h.is_null()).then_some(Handle(h))
        };
    }

    pub(super) fn wake() {
        if let Some(e) = event() {
            // SAFETY: valid event handle for the life of the program.
            unsafe { SetEvent(e) };
        }
    }

    pub(super) fn reset() {
        if let Some(e) = event() {
            // SAFETY: as above.
            unsafe { ResetEvent(e) };
        }
    }

    pub(super) fn wait(d: Duration) {
        let timer = TIMER.with(|t| t.as_ref().map(|t| t.0));
        let (Some(event), Some(timer)) = (event(), timer) else {
            std::thread::sleep(d);
            return;
        };
        // Relative due time in 100 ns units (negative = relative).
        let due = -i64::try_from(d.as_nanos() / 100).unwrap_or(i64::MAX);
        // SAFETY: valid timer handle; no completion routine.
        if unsafe { SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) } == 0 {
            std::thread::sleep(d);
            return;
        }
        let handles = [event, timer];
        // Ends on the event, the timer, or keyboard / mouse button input already in or arriving
        // in this thread's queue (wheel messages are presumably queued as mouse button input; not
        // verified). The input stays in the queue for the event loop.
        // SAFETY: two valid handles; no timeout besides the timer.
        unsafe {
            MsgWaitForMultipleObjectsEx(
                2,
                handles.as_ptr(),
                u32::MAX,
                QS_KEY | QS_MOUSEBUTTON,
                MWMO_INPUTAVAILABLE,
            );
            CancelWaitableTimer(timer);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    static WOKEN: Mutex<bool> = Mutex::new(false);
    static CV: Condvar = Condvar::new();

    pub(super) fn wake() {
        if let Ok(mut w) = WOKEN.lock() {
            *w = true;
            CV.notify_all();
        }
    }

    pub(super) fn reset() {
        if let Ok(mut w) = WOKEN.lock() {
            *w = false;
        }
    }

    /// Only [`super::wake`] ends it early (input is not visible here; Linux comes later).
    pub(super) fn wait(d: Duration) {
        let end = Instant::now() + d;
        let Ok(mut w) = WOKEN.lock() else {
            std::thread::sleep(d);
            return;
        };
        while !*w {
            let now = Instant::now();
            if now >= end {
                return;
            }
            match CV.wait_timeout(w, end - now) {
                Ok((g, _)) => w = g,
                Err(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn waits_until_the_time_or_a_wake_up() {
        begin_frame();
        let t = Instant::now();
        wait(Duration::from_millis(20));
        let e = t.elapsed();
        assert!(e >= Duration::from_millis(15), "{e:?}");
        assert!(e < Duration::from_millis(500), "{e:?}");
        let t = Instant::now();
        wait(Duration::ZERO);
        assert!(t.elapsed() < Duration::from_millis(50));

        // One test: the wake-up is process-wide, parallel tests would disturb each other.
        let h = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            wake();
        });
        let t = Instant::now();
        wait(Duration::from_secs(5));
        assert!(t.elapsed() < Duration::from_secs(4));
        let _ = h.join();
        // Until the next frame starts, every wait ends at once; a new frame forgets the wake-up.
        for _ in 0..2 {
            let t = Instant::now();
            wait(Duration::from_secs(5));
            assert!(t.elapsed() < Duration::from_secs(4));
        }
        wake();
        begin_frame();
        let t = Instant::now();
        wait(Duration::from_millis(20));
        assert!(t.elapsed() >= Duration::from_millis(15));
    }
}
