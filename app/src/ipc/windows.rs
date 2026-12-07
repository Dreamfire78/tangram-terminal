//! Windows transport: a named pipe only the own user can open, in message mode, one
//! request and one answer per connection, with time limits on both sides.
//!
//! An accepted output stream (`tt view`) keeps its pipe instance: the server makes the
//! next instance before it answers (so the name stays taken) and hands the connected one to the
//! stream's reader ([`ServerConn`]); at most [`MAX_INSTANCES`] - 1 streams at the same time.

use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING,
    ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, GetDriveTypeW, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT,
    SetNamedPipeHandleState, WaitNamedPipeW,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use super::{
    Handled, IpcError, MAX_MESSAGE, Reply, Request, decode_reply, decode_request, encode,
    instance_key,
};
use crate::view::log::stream::StreamConn;

/// Time a client has for its request and the server for its answer.
const IO_LIMIT: Duration = Duration::from_secs(2);
/// How long the client waits for a busy pipe (another client is being served).
const BUSY_WAIT_MS: u32 = 2000;
/// `GetDriveTypeW`: a network drive (`DRIVE_REMOTE`, WindowsProgramming).
const DRIVE_REMOTE: u32 = 4;
/// Pipe instances at most: the one waiting for clients and up to 16 output streams.
const MAX_INSTANCES: u32 = 17;
/// How long a stream reader waits for data before it looks whether its block was closed.
const STREAM_TICK: Duration = Duration::from_millis(250);
/// "No limit" for the writes and reads of a stream client (`INFINITE`): the other side ends it.
const NO_LIMIT: Duration = Duration::from_millis(u32::MAX as u64);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn last_error() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetLastError() }
}

/// An owned handle, closed on drop.
struct Owned(HANDLE);

// SAFETY: a kernel handle may be used from any thread.
unsafe impl Send for Owned {}
// SAFETY: concurrent overlapped operations on one handle are allowed, each with its own
// OVERLAPPED structure and event (`io`).
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: the handle is owned and not used after this.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// The user of a process token (`TOKEN_USER` with its SID in one buffer).
struct TokenUserBuf(Vec<u64>);

impl TokenUserBuf {
    /// The user of the process `process` (a handle with query rights).
    fn of_process(process: HANDLE) -> Result<Self, IpcError> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `token` receives a new handle, owned below.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(IpcError::ApiFailed {
                call: "OpenProcessToken",
                code: last_error(),
            });
        }
        let token = Owned(token);
        let mut len = 0u32;
        // SAFETY: size query with a null buffer.
        unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return Err(IpcError::ApiFailed {
                call: "GetTokenInformation",
                code: last_error(),
            });
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: the buffer has at least `len` bytes and is 8-byte aligned.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut len,
            )
        };
        if ok == 0 {
            return Err(IpcError::ApiFailed {
                call: "GetTokenInformation",
                code: last_error(),
            });
        }
        Ok(Self(buf))
    }

    fn own() -> Result<Self, IpcError> {
        // SAFETY: the pseudo handle of the own process needs no closing.
        Self::of_process(unsafe { GetCurrentProcess() })
    }

    fn sid(&self) -> *mut core::ffi::c_void {
        // SAFETY: the buffer holds a TOKEN_USER written by GetTokenInformation.
        unsafe { (*(self.0.as_ptr().cast::<TOKEN_USER>())).User.Sid }
    }

    fn sid_string(&self) -> Result<String, IpcError> {
        let mut s: *mut u16 = std::ptr::null_mut();
        // SAFETY: `s` receives a LocalAlloc'ed string, freed below.
        if unsafe { ConvertSidToStringSidW(self.sid(), &mut s) } == 0 || s.is_null() {
            return Err(IpcError::ApiFailed {
                call: "ConvertSidToStringSid",
                code: last_error(),
            });
        }
        // SAFETY: `s` is NUL-terminated.
        let len = (0..).take_while(|&i| unsafe { *s.add(i) } != 0).count();
        // SAFETY: `len` characters are readable.
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, len) });
        // SAFETY: allocated by ConvertSidToStringSidW.
        unsafe { LocalFree(s.cast()) };
        Ok(text)
    }
}

/// `\\.\pipe\Tangram-<SID>-<session>-<key of the state folder>`.
pub(super) fn pipe_name(state_dir: &Path) -> Result<String, IpcError> {
    let sid = TokenUserBuf::own()?.sid_string()?;
    let mut session = 0u32;
    // SAFETY: plain out parameter.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
    Ok(format!(
        r"\\.\pipe\tangram-{sid}-{session}-{}",
        instance_key(state_dir)
    ))
}

/// Whether `path` is on a network drive (`X:\…` with `DRIVE_REMOTE`).
pub(super) fn is_remote_drive(path: &str) -> bool {
    let p = path.strip_prefix(r"\\?\").unwrap_or(path);
    let b = p.as_bytes();
    if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return false;
    }
    let root = wide(&format!("{}:\\", char::from(b[0])));
    // SAFETY: NUL-terminated root path.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

/// A manual-reset event for overlapped I/O.
fn event() -> Result<Owned, IpcError> {
    // SAFETY: unnamed event, default security.
    let e = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if e.is_null() {
        return Err(IpcError::ApiFailed {
            call: "CreateEvent",
            code: last_error(),
        });
    }
    Ok(Owned(e))
}

/// Result of one overlapped read or write.
enum Io {
    Done(usize),
    /// The message is larger than the buffer (message mode).
    TooLarge,
    /// The other side closed the pipe.
    Closed,
    TimedOut,
    Failed,
}

/// Reads (`write = None`) into `buf` or writes `write`, waiting at most `limit`.
fn io(h: HANDLE, buf: &mut [u8], write: Option<&[u8]>, limit: Duration) -> Io {
    let ev = match event() {
        Ok(e) => e,
        Err(_) => return Io::Failed,
    };
    let mut ov = OVERLAPPED {
        hEvent: ev.0,
        ..Default::default()
    };
    let mut n = 0u32;
    // SAFETY: buffer, overlapped structure and event outlive the operation: it is waited for
    // (or cancelled and then waited for) before returning.
    let ok = unsafe {
        match write {
            Some(data) => WriteFile(h, data.as_ptr(), data.len() as u32, &mut n, &mut ov),
            None => ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, &mut ov),
        }
    };
    let mut err = if ok != 0 { 0 } else { last_error() };
    if err == ERROR_IO_PENDING {
        let ms = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: valid event handle.
        if unsafe { WaitForSingleObject(ev.0, ms) } != WAIT_OBJECT_0 {
            // SAFETY: cancels this operation; then wait for it to finish with the buffer.
            unsafe {
                CancelIoEx(h, &ov);
                GetOverlappedResult(h, &ov, &mut n, 1);
            }
            return Io::TimedOut;
        }
        // SAFETY: the operation finished.
        err = if unsafe { GetOverlappedResult(h, &ov, &mut n, 0) } != 0 {
            0
        } else {
            last_error()
        };
    }
    match err {
        0 => Io::Done(n as usize),
        ERROR_MORE_DATA => Io::TooLarge,
        ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED => Io::Closed,
        _ => Io::Failed,
    }
}

/// Reads what is there of a stream, waiting at most `limit`: a message larger than `buf` comes in
/// pieces (the frames inside are cut anywhere anyway), and data that arrives while the wait is
/// cancelled is kept. `WouldBlock` after `limit` without data, `Ok(0)` when the other side closed.
fn read_stream(h: HANDLE, buf: &mut [u8], limit: Duration) -> std::io::Result<usize> {
    let ev = event().map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;
    let mut ov = OVERLAPPED {
        hEvent: ev.0,
        ..Default::default()
    };
    let mut n = 0u32;
    // SAFETY: buffer, overlapped structure and event outlive the operation (waited for below).
    let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, &mut ov) };
    let mut err = if ok != 0 { 0 } else { last_error() };
    if err == ERROR_IO_PENDING {
        let ms = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: valid event handle.
        if unsafe { WaitForSingleObject(ev.0, ms) } != WAIT_OBJECT_0 {
            // SAFETY: cancels this read; then waits for it, which may still have completed.
            unsafe { CancelIoEx(h, &ov) };
        }
        // SAFETY: waits for the operation (finished or cancelled) with the buffer still alive.
        err = if unsafe { GetOverlappedResult(h, &ov, &mut n, 1) } != 0 {
            0
        } else {
            last_error()
        };
    }
    match err {
        0 | ERROR_MORE_DATA => Ok(n as usize),
        ERROR_OPERATION_ABORTED => Err(std::io::ErrorKind::WouldBlock.into()),
        ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED => Ok(0),
        e => Err(std::io::Error::from_raw_os_error(e as i32)),
    }
}

/// Writes all of `data` (one message), waiting at most `limit`.
fn write_stream(h: HANDLE, data: &[u8], limit: Duration) -> std::io::Result<()> {
    match io(h, &mut [], Some(data), limit) {
        Io::Done(n) if n == data.len() => Ok(()),
        Io::Done(_) => Err(std::io::ErrorKind::WriteZero.into()),
        Io::Closed => Err(std::io::ErrorKind::BrokenPipe.into()),
        Io::TimedOut => Err(std::io::ErrorKind::TimedOut.into()),
        Io::TooLarge | Io::Failed => Err(std::io::ErrorKind::Other.into()),
    }
}

/// The instance's end of an accepted stream; dropping it closes the pipe (`tt` sees the end).
struct ServerConn(Owned);

impl StreamConn for ServerConn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        read_stream(self.0.0, buf, STREAM_TICK)
    }

    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        write_stream(self.0.0, data, IO_LIMIT)
    }
}

/// The `tt` end of an accepted stream: frames out, the acknowledgement or the end in (one
/// thread each).
pub(super) struct ClientPipe(std::sync::Arc<Owned>);

impl ClientPipe {
    pub fn try_clone(&self) -> std::io::Result<Self> {
        Ok(Self(std::sync::Arc::clone(&self.0)))
    }
}

impl std::io::Read for ClientPipe {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            match read_stream(self.0.0, buf, NO_LIMIT) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                r => return r,
            }
        }
    }
}

impl std::io::Write for ClientPipe {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        write_stream(self.0.0, buf, NO_LIMIT).map(|()| buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A pipe instance with the own user as the only one allowed.
fn create_pipe(name: &[u16], first: bool, sddl: &str) -> Result<Owned, IpcError> {
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let text = wide(sddl);
    // SAFETY: `sd` receives a LocalAlloc'ed descriptor, freed below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(IpcError::ApiFailed {
            call: "ConvertStringSecurityDescriptorToSecurityDescriptor",
            code: last_error(),
        });
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let size = MAX_MESSAGE as u32 + 1024;
    // SAFETY: NUL-terminated name, valid security attributes.
    let h = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            MAX_INSTANCES,
            size,
            size,
            0,
            &sa,
        )
    };
    let err = last_error();
    // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
    unsafe { LocalFree(sd) };
    if h == INVALID_HANDLE_VALUE {
        return Err(if err == ERROR_ACCESS_DENIED {
            IpcError::PipeTaken
        } else {
            IpcError::PipeCreateFailed(err)
        });
    }
    Ok(Owned(h))
}

/// Starts the server thread. The pipe exists when this returns `Ok`.
pub(super) fn serve(
    state_dir: &Path,
    handler: impl Fn(Request) -> Handled + Send + 'static,
) -> Result<(), IpcError> {
    let name = wide(&pipe_name(state_dir)?);
    let sid = TokenUserBuf::own()?.sid_string()?;
    // Protected DACL: generic all for the own user, nobody else (no inherited entries).
    let sddl = format!("D:P(A;;GA;;;{sid})");
    let mut pipe = create_pipe(&name, true, &sddl)?;
    std::thread::Builder::new()
        .name("tangram-view".to_owned())
        .spawn(move || {
            let next = || create_pipe(&name, false, &sddl).ok();
            loop {
                if !accept(&pipe) {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                match serve_one(&pipe, &handler, &next) {
                    Served::Done => {
                        // SAFETY: valid pipe handle; the same instance waits for the next
                        // client, so the name stays taken.
                        unsafe { DisconnectNamedPipe(pipe.0) };
                    }
                    Served::Stream(listening, take) => {
                        let connected = std::mem::replace(&mut pipe, listening);
                        take(Box::new(ServerConn(connected)));
                    }
                }
            }
        })
        .map_err(|e| IpcError::Thread(e.to_string()))?;
    Ok(())
}

/// How a connection was served.
enum Served {
    /// Answered; the instance waits for the next client.
    Done,
    /// An accepted stream: the new instance that waits for clients, and what takes the
    /// connected one.
    Stream(Owned, super::TakeStream),
}

/// Waits for a client; `false` on an error.
fn accept(pipe: &Owned) -> bool {
    let Ok(ev) = event() else {
        return false;
    };
    let mut ov = OVERLAPPED {
        hEvent: ev.0,
        ..Default::default()
    };
    // SAFETY: the overlapped structure and the event live until the wait below is done.
    if unsafe { ConnectNamedPipe(pipe.0, &mut ov) } != 0 {
        return true;
    }
    match last_error() {
        ERROR_PIPE_CONNECTED => true,
        ERROR_IO_PENDING => {
            let mut n = 0u32;
            // SAFETY: valid handles; waits for the connection.
            unsafe {
                WaitForSingleObject(ev.0, INFINITE);
                GetOverlappedResult(pipe.0, &ov, &mut n, 0) != 0
            }
        }
        _ => false,
    }
}

fn serve_one(
    pipe: &Owned,
    handler: &impl Fn(Request) -> Handled,
    next: &dyn Fn() -> Option<Owned>,
) -> Served {
    let mut buf = vec![0u8; MAX_MESSAGE];
    let handled: Handled = match io(pipe.0, &mut buf, None, IO_LIMIT) {
        Io::Done(n) => match decode_request(&buf[..n]) {
            Ok(req) => handler(req),
            Err(e) => Reply::error(&e).into(),
        },
        Io::TooLarge => Reply::error(&IpcError::RequestTooLarge).into(),
        Io::Closed | Io::TimedOut | Io::Failed => return Served::Done,
    };
    let Handled { reply, take } = handled;
    // A stream keeps this instance: the next one must exist before the answer goes out.
    let (reply, stream) = match take {
        Some(take) => match next() {
            Some(listening) => (reply, Some((listening, take))),
            None => (Reply::error(&IpcError::TooManyStreams).for_stream(), None),
        },
        None => (reply, None),
    };
    let data = encode(&reply);
    if !matches!(io(pipe.0, &mut [], Some(&data), IO_LIMIT), Io::Done(_)) {
        return Served::Done;
    }
    if let Some((listening, take)) = stream {
        return Served::Stream(listening, take);
    }
    // Disconnecting drops unread data: wait (briefly) until the client has read the answer
    // and closed its end.
    let mut rest = [0u8; 16];
    let _ = io(pipe.0, &mut rest, None, IO_LIMIT);
    Served::Done
}

/// Why sending did not work.
pub(super) enum SendError {
    /// No instance has the pipe open.
    NoInstance,
    Failed(IpcError),
}

/// Sends `req` to the running instance of `state_dir` and returns its answer.
pub(super) fn send(state_dir: &Path, req: &Request) -> Result<Reply, SendError> {
    let h = connect(state_dir)?;
    exchange(&h, req)
}

/// Sends a `stream` request; on an accepted one the pipe carries the frames afterwards.
pub(super) fn send_stream(
    state_dir: &Path,
    req: &Request,
) -> Result<(Reply, ClientPipe), SendError> {
    let h = connect(state_dir)?;
    let reply = exchange(&h, req)?;
    Ok((reply, ClientPipe(std::sync::Arc::new(h))))
}

/// The request out, the answer in.
fn exchange(h: &Owned, req: &Request) -> Result<Reply, SendError> {
    let data = encode(req);
    if !matches!(io(h.0, &mut [], Some(&data), IO_LIMIT * 2), Io::Done(_)) {
        return Err(SendError::Failed(IpcError::NoAnswerSend));
    }
    let mut buf = vec![0u8; MAX_MESSAGE];
    match io(h.0, &mut buf, None, IO_LIMIT * 2) {
        Io::Done(n) => decode_reply(&buf[..n]).map_err(SendError::Failed),
        _ => Err(SendError::Failed(IpcError::NoAnswerReply)),
    }
}

/// Opens the pipe of the running instance of `state_dir` and checks its server.
fn connect(state_dir: &Path) -> Result<Owned, SendError> {
    let name = pipe_name(state_dir).map_err(SendError::Failed)?;
    let wname = wide(&name);
    let mut busy = 0;
    let h = loop {
        // SAFETY: NUL-terminated name; the server only gets an identification token.
        let h = unsafe {
            CreateFileW(
                wname.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE {
            break Owned(h);
        }
        match last_error() {
            ERROR_FILE_NOT_FOUND => return Err(SendError::NoInstance),
            ERROR_PIPE_BUSY if busy < 3 => {
                busy += 1;
                // SAFETY: NUL-terminated name.
                unsafe { WaitNamedPipeW(wname.as_ptr(), BUSY_WAIT_MS) };
            }
            ERROR_PIPE_BUSY => {
                return Err(SendError::Failed(IpcError::Busy));
            }
            ERROR_ACCESS_DENIED => {
                return Err(SendError::Failed(IpcError::AccessDenied));
            }
            e => {
                return Err(SendError::Failed(IpcError::ConnectFailed(e)));
            }
        }
    };
    let mode = PIPE_READMODE_MESSAGE;
    // SAFETY: valid handle, plain in parameter.
    unsafe { SetNamedPipeHandleState(h.0, &mode, std::ptr::null(), std::ptr::null()) };
    let server = check_server(&h).map_err(SendError::Failed)?;
    // The window of the instance may come to the front (focus rules of Windows).
    // SAFETY: plain call.
    unsafe { AllowSetForegroundWindow(server) };
    Ok(h)
}

/// The server process belongs to the own user; returns its process id.
fn check_server(h: &Owned) -> Result<u32, IpcError> {
    let mut pid = 0u32;
    // SAFETY: valid pipe handle, plain out parameter.
    if unsafe { GetNamedPipeServerProcessId(h.0, &mut pid) } == 0 {
        return Err(IpcError::NotVerifiable(last_error()));
    }
    // SAFETY: query rights only; the handle is owned below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(IpcError::NotVerifiable(last_error()));
    }
    let process = Owned(process);
    let theirs = TokenUserBuf::of_process(process.0)?;
    let mine = TokenUserBuf::own()?;
    // SAFETY: both SIDs are valid while the buffers live.
    if unsafe { EqualSid(theirs.sid(), mine.sid()) } == 0 {
        return Err(IpcError::OtherUser);
    }
    Ok(pid)
}
