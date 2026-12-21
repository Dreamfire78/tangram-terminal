//! Windows: the pipe, process checks and elevation. [`server`] is Tangram's side, [`host`] the
//! helper's.

pub mod host;
pub mod server;

use std::fmt;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetExitCodeProcess, GetProcessId, INFINITE, OpenProcess,
    OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};

use crate::proto::{HEADER_LEN, ProtoError, parse_header};

pub use server::{AdminError, Launch, Link, LinkEvent, Listener};

pub(crate) use tangram_base::wide::wide;

pub(crate) fn last_error() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetLastError() }
}

/// An owned kernel handle, closed on drop.
pub(crate) struct Owned(pub(crate) HANDLE);

// SAFETY: a kernel handle may be used from any thread.
unsafe impl Send for Owned {}
// SAFETY: all uses go through system calls that are safe to call from several threads.
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: the handle is owned and not used after this.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// A manual-reset event for overlapped I/O.
fn event() -> Option<Owned> {
    // SAFETY: unnamed event, default security.
    let e = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    (!e.is_null()).then_some(Owned(e))
}

/// Why a pipe operation ended without data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeEnd {
    /// The other side closed the pipe (or it was disconnected / cancelled).
    Closed,
    /// The time limit passed.
    TimedOut,
    /// Another error of the system (code).
    Failed(u32),
}

impl fmt::Display for PipeEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PipeEnd::Closed => f.write_str("pipe closed"),
            PipeEnd::TimedOut => f.write_str("time limit passed"),
            PipeEnd::Failed(c) => write!(f, "pipe error {c}"),
        }
    }
}

/// Why reading a message failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// The pipe failed or ended.
    Pipe(PipeEnd),
    /// The message was malformed.
    Proto(ProtoError),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Pipe(e) => e.fmt(f),
            FrameError::Proto(e) => e.fmt(f),
        }
    }
}

/// One end of a pipe opened with `FILE_FLAG_OVERLAPPED`: reads and writes of different threads never block each
/// other, and every operation can have a time limit. [`Pipe::cancel`] ends all pending operations (any thread).
pub struct Pipe(pub(crate) Owned);

impl Pipe {
    /// One overlapped read (`write = None`) or write, waiting at most `limit` (`None`: no limit).
    fn op(
        &self,
        buf: &mut [u8],
        write: Option<&[u8]>,
        limit: Option<Duration>,
    ) -> Result<usize, PipeEnd> {
        let h = self.0.0;
        let ev = event().ok_or(PipeEnd::Failed(last_error()))?;
        let mut ov = OVERLAPPED {
            hEvent: ev.0,
            ..Default::default()
        };
        let mut n = 0u32;
        let len = |l: usize| u32::try_from(l).unwrap_or(u32::MAX);
        // SAFETY: buffer, overlapped structure and event outlive the operation: it is waited for (or cancelled and
        // then waited for) before returning.
        let ok = unsafe {
            match write {
                Some(data) => WriteFile(h, data.as_ptr(), len(data.len()), &mut n, &mut ov),
                None => ReadFile(h, buf.as_mut_ptr(), len(buf.len()), &mut n, &mut ov),
            }
        };
        let mut err = if ok != 0 { 0 } else { last_error() };
        if err == ERROR_IO_PENDING {
            let ms = limit.map_or(INFINITE, |l| {
                u32::try_from(l.as_millis()).unwrap_or(INFINITE - 1)
            });
            // SAFETY: valid event handle.
            if unsafe { WaitForSingleObject(ev.0, ms) } != WAIT_OBJECT_0 {
                // SAFETY: cancels this operation; then wait for it to finish with the buffer.
                unsafe {
                    CancelIoEx(h, &ov);
                    GetOverlappedResult(h, &ov, &mut n, 1);
                }
                return Err(PipeEnd::TimedOut);
            }
            // SAFETY: the operation finished.
            err = if unsafe { GetOverlappedResult(h, &ov, &mut n, 0) } != 0 {
                0
            } else {
                last_error()
            };
        }
        match err {
            0 if write.is_none() && n == 0 && !buf.is_empty() => Err(PipeEnd::Closed),
            0 => Ok(n as usize),
            ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA => Err(PipeEnd::Closed),
            // Cancelled by `cancel` (another thread ends the session).
            995 => Err(PipeEnd::Closed),
            e => Err(PipeEnd::Failed(e)),
        }
    }

    /// Fills `buf` completely; the limit is for the whole buffer.
    pub fn read_exact(&self, buf: &mut [u8], limit: Option<Duration>) -> Result<(), PipeEnd> {
        let deadline = limit.map(|l| Instant::now() + l);
        let mut pos = 0;
        while pos < buf.len() {
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return Err(PipeEnd::TimedOut);
            }
            pos += self.op(&mut buf[pos..], None, left)?;
        }
        Ok(())
    }

    /// Writes all of `data`; the limit is for the whole buffer.
    pub fn write_all(&self, data: &[u8], limit: Option<Duration>) -> Result<(), PipeEnd> {
        let deadline = limit.map(|l| Instant::now() + l);
        let mut pos = 0;
        while pos < data.len() {
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return Err(PipeEnd::TimedOut);
            }
            let n = self.op(&mut [], Some(&data[pos..]), left)?;
            if n == 0 {
                return Err(PipeEnd::Closed);
            }
            pos += n;
        }
        Ok(())
    }

    /// Reads one message: kind and payload (`limit` for the whole message).
    pub fn read_frame(&self, limit: Option<Duration>) -> Result<(u8, Vec<u8>), FrameError> {
        let deadline = limit.map(|l| Instant::now() + l);
        let mut h = [0u8; HEADER_LEN];
        self.read_exact(&mut h, limit).map_err(FrameError::Pipe)?;
        let (kind, len) = parse_header(&h).map_err(FrameError::Proto)?;
        let mut payload = vec![0u8; len];
        let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        self.read_exact(&mut payload, left)
            .map_err(FrameError::Pipe)?;
        Ok((kind, payload))
    }

    /// Ends every pending read and write on this pipe (from any thread); later ones fail as well once the pipe
    /// is disconnected or closed by the caller.
    pub fn cancel(&self) {
        // SAFETY: valid handle; null cancels all operations of all threads on it.
        unsafe { CancelIoEx(self.0.0, std::ptr::null()) };
    }
}

/// A process handle (query and wait rights) and its id. Holding it keeps the id from being given to another
/// process.
pub struct Process {
    pub(crate) handle: Owned,
    pub(crate) pid: u32,
}

impl Process {
    /// Opens process `pid` for querying and waiting.
    pub fn open(pid: u32) -> Option<Self> {
        // SAFETY: plain call; the handle is owned below.
        let h = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        (!h.is_null()).then(|| Self {
            handle: Owned(h),
            pid,
        })
    }

    /// Takes ownership of a process handle (e.g. from `ShellExecuteExW` or a `std::process::Child`).
    pub(crate) fn from_handle(h: HANDLE) -> Option<Self> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let handle = Owned(h);
        // SAFETY: valid process handle.
        let pid = unsafe { GetProcessId(h) };
        (pid != 0).then_some(Self { handle, pid })
    }

    /// Process ID of the helper.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Waits up to `timeout` for the end; `true` if it ended.
    pub fn wait(&self, timeout: Duration) -> bool {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(INFINITE - 1);
        // SAFETY: valid handle.
        unsafe { WaitForSingleObject(self.handle.0, ms) == WAIT_OBJECT_0 }
    }

    /// The exit code once it ended.
    pub fn exit_code(&self) -> Option<u32> {
        if !self.wait(Duration::ZERO) {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: valid handle, plain out parameter.
        (unsafe { GetExitCodeProcess(self.handle.0, &mut code) } != 0).then_some(code)
    }

    /// The program file of the process as (volume serial, file index): the same file has the same identity, however
    /// its path is written (case, short names, links to it).
    pub fn image_identity(&self) -> Option<(u32, u64)> {
        image_identity_of(self.handle.0)
    }
}

/// (volume serial, file index) of the program file of process `h`.
fn image_identity_of(h: HANDLE) -> Option<(u32, u64)> {
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: buffer of `len` characters, plain out parameter.
    if unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) } == 0
    {
        return None;
    }
    buf.truncate(len as usize);
    buf.push(0);
    // SAFETY: NUL-terminated path; only attributes are read, every sharing mode allowed.
    let f = unsafe {
        CreateFileW(
            buf.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if f == INVALID_HANDLE_VALUE {
        return None;
    }
    let f = Owned(f);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: valid file handle, plain out parameter.
    if unsafe { GetFileInformationByHandle(f.0, &mut info) } == 0 {
        return None;
    }
    Some((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

/// The identity of the own program file (see [`Process::image_identity`]).
pub fn own_image_identity() -> Option<(u32, u64)> {
    // SAFETY: the pseudo handle of the own process needs no closing.
    image_identity_of(unsafe { GetCurrentProcess() })
}

/// The token of the own process, for queries.
fn own_token() -> Option<Owned> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` receives a new handle, owned below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    Some(Owned(token))
}

/// Whether this process runs with admin rights (an elevated token). Then an admin block starts its shell directly,
/// without helper and UAC.
pub fn is_elevated() -> bool {
    let Some(token) = own_token() else {
        return false;
    };
    let mut e = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    // SAFETY: the buffer is a TOKEN_ELEVATION of the given size.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            (&mut e as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    ok != 0 && e.TokenIsElevated != 0
}

/// The own user's SID as text (`S-1-5-21-…`), for the pipe's ACL.
pub(crate) fn own_sid_string() -> Option<String> {
    let token = own_token()?;
    let mut len = 0u32;
    // SAFETY: size query with a null buffer.
    unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: the buffer has at least `len` bytes and is 8-byte aligned.
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut len,
        )
    } == 0
    {
        return None;
    }
    // SAFETY: the buffer holds a TOKEN_USER written by GetTokenInformation.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: `s` receives a LocalAlloc'ed string, freed below.
    if unsafe { ConvertSidToStringSidW(sid, &mut s) } == 0 || s.is_null() {
        return None;
    }
    // SAFETY: `s` is NUL-terminated.
    let n = (0..).take_while(|&i| unsafe { *s.add(i) } != 0).count();
    // SAFETY: `n` characters are readable.
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, n) });
    // SAFETY: allocated by ConvertSidToStringSidW.
    unsafe { LocalFree(s.cast()) };
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_image_is_the_own_image_and_another_program_is_not() {
        let me = Process::open(std::process::id()).unwrap();
        assert_eq!(me.image_identity(), own_image_identity());
        assert!(own_image_identity().is_some());
        // Another program file (cmd.exe of the system) is another identity.
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "ping -n 3 127.0.0.1 >nul"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let other = Process::open(child.id()).unwrap();
        assert!(other.image_identity().is_some());
        assert_ne!(other.image_identity(), own_image_identity());
        let _ = child.kill();
        let _ = child.wait();
        assert!(other.wait(Duration::from_secs(5)));
        assert!(other.exit_code().is_some());
    }

    #[test]
    fn the_own_sid_is_a_user_sid() {
        let sid = own_sid_string().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
    }
}
