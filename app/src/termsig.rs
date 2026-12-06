//! Ending on `SIGTERM` and `SIGHUP` (Unix): the desktop ends the session (logout, shutdown), `kill`
//! asks the program to end, or the terminal that started it closed. Without a handler the program
//! ended at once and the state of the session since the last save was lost. Now it ends as when its
//! last window is closed: the state is saved while the shells still run, then everything ends.
//!
//! The handler only does what is async-signal-safe: it sets a flag and writes one byte into a pipe.
//! A thread reading the other end wakes the window; its frame sees [`requested`] and quits. The
//! signal mask is not touched (the shells would inherit it).

#[cfg(unix)]
mod imp {
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    use crate::sysevents::Waker;

    static REQUESTED: AtomicBool = AtomicBool::new(false);
    /// The write end of the wake-up pipe (-1 before `install`).
    static PIPE_W: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn on_signal(_sig: libc::c_int) {
        // Only async-signal-safe calls: atomics, write(2), errno kept for the interrupted code.
        #[cfg(target_os = "linux")]
        // SAFETY: errno is thread-local; the pointer is valid for this thread.
        let errno = unsafe { *libc::__errno_location() };
        REQUESTED.store(true, Ordering::SeqCst);
        let fd = PIPE_W.load(Ordering::SeqCst);
        if fd >= 0 {
            let byte = 1u8;
            // SAFETY: writes one byte from a local; a full pipe (O_NONBLOCK) fails harmlessly – a
            // wake-up is pending then anyway.
            unsafe {
                libc::write(fd, (&raw const byte).cast::<libc::c_void>(), 1);
            }
        }
        #[cfg(target_os = "linux")]
        // SAFETY: as above.
        unsafe {
            *libc::__errno_location() = errno;
        }
    }

    pub(super) fn requested() -> bool {
        REQUESTED.load(Ordering::SeqCst)
    }

    pub(super) fn install(waker: Waker) {
        if PIPE_W.load(Ordering::SeqCst) >= 0 {
            return; // once per process
        }
        let mut fds = [-1 as libc::c_int; 2];
        // SAFETY: `fds` has room for the two descriptors.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            eprintln!(
                "tangram: termination signals: no pipe: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
        let [read_fd, write_fd] = fds;
        // SAFETY: plain fcntl calls on the descriptors just created (not inherited by the shells;
        // the write end never blocks inside the handler).
        unsafe {
            for fd in fds {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            let flags = libc::fcntl(write_fd, libc::F_GETFL);
            libc::fcntl(write_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        let reader = std::thread::Builder::new()
            .name("termination signals".into())
            .spawn(move || {
                let mut buf = [0u8; 16];
                loop {
                    // SAFETY: reads into the local buffer.
                    let n = unsafe {
                        libc::read(read_fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len())
                    };
                    if n > 0 {
                        waker();
                    } else if n < 0
                        && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                    {
                        continue;
                    } else {
                        break;
                    }
                }
            });
        if let Err(e) = reader {
            eprintln!("tangram: termination signals: no thread: {e}");
            // SAFETY: closing the descriptors created above, used by nobody.
            unsafe {
                libc::close(read_fd);
                libc::close(write_fd);
            }
            return;
        }
        PIPE_W.store(write_fd, Ordering::SeqCst);
        for sig in [libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: a zeroed sigaction with an empty mask and our handler; the handler only does
            // async-signal-safe work. SA_RESTART keeps the other threads' system calls going.
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                if libc::sigaction(sig, &sa, std::ptr::null_mut()) != 0 {
                    eprintln!(
                        "tangram: termination signals: signal {sig} not handled: {}",
                        std::io::Error::last_os_error()
                    );
                }
            }
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use crate::sysevents::Waker;

    pub(super) fn requested() -> bool {
        false
    }

    pub(super) fn install(_waker: Waker) {}
}

/// Handles `SIGTERM`/`SIGHUP` from now on: `waker` wakes the window when one arrives (once per
/// process; later calls do nothing).
pub(crate) fn install(waker: crate::sysevents::Waker) {
    imp::install(waker);
}

/// Whether the system asked the program to end.
pub(crate) fn requested() -> bool {
    imp::requested()
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn a_hangup_sets_the_flag_and_wakes_the_window() {
        let woken = Arc::new(AtomicUsize::new(0));
        let w = Arc::clone(&woken);
        super::install(Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        }));
        // SAFETY: raises a signal whose handler was just installed (it only sets a flag).
        unsafe {
            libc::raise(libc::SIGHUP);
        }
        let end = Instant::now() + Duration::from_secs(5);
        while woken.load(Ordering::SeqCst) == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(super::requested());
        assert!(woken.load(Ordering::SeqCst) >= 1);
    }
}
