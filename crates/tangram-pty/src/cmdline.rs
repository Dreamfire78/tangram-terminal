//! Command line of a running program (for the block title).

use crate::procs::{process_table, running_child_entries};

/// A program started by a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProgram {
    /// Process id (to wait for its end with [`on_process_exit`]).
    pub pid: u32,
    /// Command line as the user would type it: program name without folder and `.exe`,
    /// arguments as passed (`ssh root@host`).
    pub command_line: String,
}

/// The program that `pid` (a shell) runs right now. With several running programs the last
/// one in the process table (the most recently started in practice) is used. `None` if there
/// is none or its command line cannot be read (access denied, process gone, unsupported
/// platform); never panics.
///
/// Reads the process table once per call: call it on demand, never in a loop.
pub fn running_program(pid: u32) -> Option<RunningProgram> {
    let table = process_table()?;
    let child = running_child_entries(&table, pid).into_iter().next_back()?;
    let raw = command_line_of(child.pid)?;
    let command_line = format_command_line(&raw);
    (!command_line.is_empty()).then_some(RunningProgram {
        pid: child.pid,
        command_line,
    })
}

/// Runs `callback` on a helper thread once the process `pid` has ended (the thread sleeps in
/// the OS until then: no polling). Returns `false` if that is not possible (process already
/// gone, access denied, platform without support); the callback is dropped unused then.
#[cfg(windows)]
pub fn on_process_exit(pid: u32, callback: impl FnOnce() + Send + 'static) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    // SAFETY: OpenProcess returns an owned handle (or null, checked). It is moved into the
    // thread as an integer, used only for the wait and closed there exactly once.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let raw = handle as usize;
    let spawned = std::thread::Builder::new()
        .name("tangram-pty-exit-watch".into())
        .spawn(move || {
            let h = raw as windows_sys::Win32::Foundation::HANDLE;
            // SAFETY: `h` is the valid handle from above, closed once after the wait.
            unsafe {
                WaitForSingleObject(h, INFINITE);
                CloseHandle(h);
            }
            callback();
        });
    if spawned.is_err() {
        // SAFETY: the thread did not start, so the handle is still ours to close.
        unsafe { CloseHandle(handle) };
        return false;
    }
    true
}

/// Linux: a pidfd (`pidfd_open`, Linux 5.3+) becomes readable when the process ends; a helper
/// thread sleeps in `poll` until then. The process is a child of the shell, not of this program,
/// so `waitid` cannot wait for it; without pidfd support this returns `false`.
#[cfg(target_os = "linux")]
pub fn on_process_exit(pid: u32, callback: impl FnOnce() + Send + 'static) -> bool {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: plain system call without pointers; a non-negative result is a new descriptor
    // that this function owns.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    let Ok(raw) = i32::try_from(raw) else {
        return false;
    };
    if raw < 0 {
        return false;
    }
    // SAFETY: `raw` is the open descriptor from above, owned by nobody else.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    std::thread::Builder::new()
        .name("tangram-pty-exit-watch".into())
        .spawn(move || {
            let mut p = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            loop {
                // SAFETY: one valid pollfd for the duration of the call.
                let n = unsafe { libc::poll(&mut p, 1, -1) };
                if n > 0 {
                    break;
                }
                if n < 0
                    && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                {
                    return; // cannot wait: the end is not reported
                }
            }
            drop(fd);
            callback();
        })
        .is_ok()
}

/// See the Windows version; not available on this platform.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn on_process_exit(_pid: u32, _callback: impl FnOnce() + Send + 'static) -> bool {
    false
}

/// Splits the program off a raw command line: `(program token without quotes, rest)`.
fn split_program(raw: &str) -> (&str, &str) {
    let raw = raw.trim();
    if let Some(inner) = raw.strip_prefix('"') {
        match inner.find('"') {
            Some(end) => (&inner[..end], inner[end + 1..].trim_start()),
            None => (inner, ""),
        }
    } else {
        match raw.find(char::is_whitespace) {
            Some(i) => (&raw[..i], raw[i..].trim_start()),
            None => (raw, ""),
        }
    }
}

/// `"C:\Windows\System32\OpenSSH\ssh.exe" root@host -p 22` becomes `ssh root@host -p 22`.
/// Quotes inside the arguments are kept; a program name with spaces keeps its quotes.
pub(crate) fn format_command_line(raw: &str) -> String {
    let (program, rest) = split_program(raw);
    let file = program.rsplit(['\\', '/']).next().unwrap_or(program);
    let lower = file.to_ascii_lowercase();
    let name = if lower.ends_with(".exe") || lower.ends_with(".com") {
        &file[..file.len() - 4]
    } else {
        file
    };
    let name = if name.contains(char::is_whitespace) {
        format!("\"{name}\"")
    } else {
        name.to_owned()
    };
    if rest.is_empty() {
        name
    } else {
        format!("{name} {rest}")
    }
}

#[cfg(windows)]
fn command_line_of(pid: u32) -> Option<String> {
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, UNICODE_STRING};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // 32 KiB in u64 units (8-byte aligned, as UNICODE_STRING requires); Windows limits
    // command lines to 32767 characters.
    let mut buf = vec![0u64; 4096];
    let bytes = u32::try_from(buf.len() * 8).ok()?;
    // SAFETY: OpenProcess returns an owned handle that is closed right after the query. The
    // query writes at most `bytes` bytes into `buf`; on success the buffer starts with a
    // UNICODE_STRING whose `Buffer` points into the same buffer, and that range is checked to
    // lie fully inside the returned length before it is read.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut ret = 0u32;
        let status = NtQueryInformationProcess(
            h,
            ProcessCommandLineInformation,
            buf.as_mut_ptr().cast(),
            bytes,
            &mut ret,
        );
        CloseHandle(h);
        if status < 0 {
            return None;
        }
        let us = &*(buf.as_ptr().cast::<UNICODE_STRING>());
        let base = buf.as_ptr() as usize;
        let start = us.Buffer as usize;
        let len_bytes = usize::from(us.Length);
        let total = usize::try_from(ret).ok()?.min(buf.len() * 8);
        if us.Buffer.is_null()
            || !len_bytes.is_multiple_of(2)
            || start < base
            || !start.is_multiple_of(2)
            || start - base + len_bytes > total
        {
            return None;
        }
        let units = std::slice::from_raw_parts(us.Buffer, len_bytes / 2);
        Some(String::from_utf16_lossy(units))
    }
}

#[cfg(target_os = "linux")]
fn command_line_of(pid: u32) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let parts: Vec<String> = raw
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn command_line_of(_pid: u32) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_formatting() {
        let f = format_command_line;
        assert_eq!(
            f(r"C:\Windows\System32\OpenSSH\ssh.exe root@server1"),
            "ssh root@server1"
        );
        assert_eq!(
            f(r#""C:\Windows\System32\PING.EXE" -n 30 127.0.0.1"#),
            "PING -n 30 127.0.0.1"
        );
        assert_eq!(f(r#"ssh -o "A B=c" host"#), r#"ssh -o "A B=c" host"#);
        assert_eq!(
            f(r#""C:\Program Files\x y\tool.exe" "a b""#),
            r#"tool "a b""#
        );
        assert_eq!(f(r#""C:\a\my tool.exe" x"#), r#""my tool" x"#);
        assert_eq!(f("/usr/bin/ssh host"), "ssh host");
        assert_eq!(f("  "), "");
        assert_eq!(f(r#""C:\a\b.exe"#), "b");
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn exit_watch_fires_when_the_process_ends() {
        #[cfg(windows)]
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/c", "ping -n 2 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let mut child = std::process::Command::new("sleep")
            .arg("1")
            .spawn()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(on_process_exit(child.id(), move || {
            let _ = tx.send(());
        }));
        assert!(rx.recv_timeout(std::time::Duration::from_secs(20)).is_ok());
        let _ = child.wait();
        // A process that is gone cannot be watched.
        assert!(!on_process_exit(u32::MAX - 1, || {}));
    }

    #[test]
    fn own_process_without_children_does_not_panic() {
        let _ = running_program(std::process::id());
    }
}
