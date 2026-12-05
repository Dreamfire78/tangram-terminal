//! Sending a termination request to one process (platform specific).

use crate::{ErrorKind, Result, Signal, SysError};

/// Refuses PIDs that must never be signalled (0 would address a whole process group on Unix).
pub(crate) fn check_pid(pid: u32) -> Result<()> {
    if pid == 0 || pid > i32::MAX as u32 {
        return Err(SysError::new(ErrorKind::InvalidArgument, "invalid pid"));
    }
    if pid == std::process::id() {
        return Err(SysError::new(
            ErrorKind::InvalidArgument,
            "refusing to terminate the own process",
        ));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn kill_pid(pid: u32, _signal: Signal) -> Result<()> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        TerminateProcess,
    };

    fn last_error(what: &str) -> SysError {
        let e = std::io::Error::last_os_error();
        let code = e.raw_os_error().unwrap_or(0);
        let kind = match code as u32 {
            ERROR_ACCESS_DENIED => ErrorKind::PermissionDenied,
            ERROR_INVALID_PARAMETER => ErrorKind::NotFound,
            _ => ErrorKind::Other,
        };
        SysError::with_code(kind, code, format!("{what} failed"))
    }

    check_pid(pid)?;
    // SAFETY: plain Win32 calls; the handle is closed on every path after a successful OpenProcess.
    unsafe {
        // The query right lets us tell "already exited" from "denied"; fall back to terminate-only.
        let mut handle = OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        }
        if handle.is_null() {
            return Err(last_error("OpenProcess"));
        }
        let ok = TerminateProcess(handle, 1);
        let err = if ok == 0 {
            let mut e = last_error("TerminateProcess");
            // An already exited process whose handle is still held elsewhere reports access denied.
            let mut exit_code = 0u32;
            if e.kind == ErrorKind::PermissionDenied
                && GetExitCodeProcess(handle, &mut exit_code) != 0
                && exit_code != STILL_ACTIVE as u32
            {
                e = SysError::with_code(ErrorKind::NotFound, 0, "process has already exited");
            }
            Some(e)
        } else {
            None
        };
        CloseHandle(handle);
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

#[cfg(unix)]
pub(crate) fn kill_pid(pid: u32, signal: Signal) -> Result<()> {
    check_pid(pid)?;
    let sig = match signal {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
        Signal::Int => libc::SIGINT,
        Signal::Hup => libc::SIGHUP,
    };
    // SAFETY: kill(2) with a validated positive pid has no memory-safety requirements.
    let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
    if rc == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    let code = e.raw_os_error().unwrap_or(0);
    let kind = match code {
        libc::ESRCH => ErrorKind::NotFound,
        libc::EPERM => ErrorKind::PermissionDenied,
        _ => ErrorKind::Other,
    };
    Err(SysError::with_code(kind, code, "kill failed"))
}
