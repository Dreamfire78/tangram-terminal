//! Tangram's side: the pipe with its ACL, the start of the helper, the check of the client and the
//! handshake. Everything here blocks (a UAC prompt can take as long as the user wants): call it on a worker thread.

use std::fmt;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, HWND, INVALID_HANDLE_VALUE,
    LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
use zeroize::Zeroizing;

use super::{FrameError, Owned, Pipe, PipeEnd, Process, event, last_error, own_sid_string, wide};
use crate::proto::{FromHost, HostArgs, PipeId, Secret, StartSpec, ToHost, VERSION};

/// How long Tangram waits for the started helper to connect (after the UAC prompt was answered).
pub const CONNECT_LIMIT: Duration = Duration::from_secs(30);
/// Time for each step of the handshake.
pub const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
/// Time the helper has to start the shell.
const START_LIMIT: Duration = Duration::from_secs(30);
/// Time limit of one write after the start (the helper always reads; a stuck helper ends the session).
const WRITE_LIMIT: Duration = Duration::from_secs(10);
/// Pipe buffers.
const BUFFER: u32 = 64 * 1024;
/// After `KILL`: how long the pipe stays connected so that the helper reads it and reports the end (disconnecting
/// drops unread data); then it is disconnected anyway.
const KILL_GRACE: Duration = Duration::from_secs(2);

use tangram_base::lock;

/// How the helper is started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// With admin rights after a UAC prompt (`runas`) owned by window `hwnd` (0: none).
    Elevated {
        /// Handle of the window that owns the prompt; 0 for none.
        hwnd: isize,
    },
    /// Directly, without elevation and without a window: tests, and debug builds with `TANGRAM_ADMIN_TEST=direct`.
    Direct,
}

/// Why no admin shell could be set up. `Display` is English (logs); the app words it for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminError {
    /// The UAC prompt was declined.
    Declined,
    /// No random numbers for pipe name and secret.
    Random,
    /// The pipe could not be created (system error).
    Pipe(u32),
    /// The helper could not be started (system error).
    Launch(u32),
    /// The helper ended before it connected (its exit code, if known).
    HelperEnded(Option<u32>),
    /// The helper did not connect or answer in time.
    TimedOut,
    /// The helper answered with something else than the handshake (wrong secret, version or message).
    Refused,
    /// The pipe broke during the handshake.
    Lost(PipeEnd),
    /// The helper could not start the shell (reason of the system).
    Shell(String),
}

impl fmt::Display for AdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdminError::Declined => f.write_str("UAC prompt declined"),
            AdminError::Random => f.write_str("no random source"),
            AdminError::Pipe(c) => write!(f, "cannot create the pipe (error {c})"),
            AdminError::Launch(c) => write!(f, "cannot start the admin helper (error {c})"),
            AdminError::HelperEnded(Some(c)) => write!(f, "admin helper ended with code {c}"),
            AdminError::HelperEnded(None) => f.write_str("admin helper ended"),
            AdminError::TimedOut => f.write_str("admin helper did not answer in time"),
            AdminError::Refused => f.write_str("admin helper handshake refused"),
            AdminError::Lost(e) => write!(f, "admin helper connection lost: {e}"),
            AdminError::Shell(r) => write!(f, "shell could not be started: {r}"),
        }
    }
}

impl std::error::Error for AdminError {}

fn lost(e: FrameError) -> AdminError {
    match e {
        FrameError::Pipe(PipeEnd::TimedOut) => AdminError::TimedOut,
        FrameError::Pipe(p) => AdminError::Lost(p),
        FrameError::Proto(_) => AdminError::Refused,
    }
}

/// Sets up an admin shell: pipe, helper start (`how`), check of the client, handshake, shell start. `start` gives
/// what to start; it is called just before it is sent (the block's size may have changed during the UAC prompt).
/// Blocks for the whole prompt.
pub fn open(
    exe: &Path,
    how: Launch,
    start: impl FnOnce() -> StartSpec,
) -> Result<Link, AdminError> {
    let id = PipeId::random().map_err(|_| AdminError::Random)?;
    let secret = Secret::random().map_err(|_| AdminError::Random)?;
    let listener = Listener::create(id)?;
    let args = HostArgs {
        id,
        parent: std::process::id(),
        secret: secret.clone(),
    };
    let helper = launch(exe, &args, how)?;
    listener.accept(&helper, Instant::now() + CONNECT_LIMIT)?;
    listener.handshake(helper, &secret, start)
}

/// Starts the helper `exe` with `args`.
pub fn launch(exe: &Path, args: &HostArgs, how: Launch) -> Result<Process, AdminError> {
    match how {
        Launch::Elevated { hwnd } => launch_elevated(exe, args, hwnd as HWND),
        Launch::Direct => launch_direct(exe, args),
    }
}

/// `ShellExecuteExW` with `runas`: shows the UAC prompt and waits for its answer.
fn launch_elevated(exe: &Path, args: &HostArgs, hwnd: HWND) -> Result<Process, AdminError> {
    let file = wide(exe);
    let params = Zeroizing::new(wide(args.parameters().as_str()));
    let verb = wide("runas");
    // SAFETY: plain call; balanced by CoUninitialize below when it succeeded.
    let hr = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    // SAFETY: all-zero is a valid SHELLEXECUTEINFOW (null pointers, no flags).
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.hwnd = hwnd;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: the structure and its strings live until the call returns.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    let err = last_error();
    if hr >= 0 {
        // SAFETY: balances the successful CoInitializeEx of this thread.
        unsafe { CoUninitialize() };
    }
    if ok == 0 {
        return Err(if err == ERROR_CANCELLED {
            AdminError::Declined
        } else {
            AdminError::Launch(err)
        });
    }
    // Without a process handle nothing can be checked: fail closed.
    Process::from_handle(info.hProcess).ok_or(AdminError::Launch(0))
}

/// A child process without elevation and without a window.
fn launch_direct(exe: &Path, args: &HostArgs) -> Result<Process, AdminError> {
    use std::os::windows::io::IntoRawHandle;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let secret = args.secret.to_hex();
    let child = std::process::Command::new(exe)
        .arg(crate::proto::HOST_ARG)
        .arg(args.id.to_hex())
        .arg(args.parent.to_string())
        .arg(secret.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| AdminError::Launch(e.raw_os_error().unwrap_or(0) as u32))?;
    Process::from_handle(child.into_raw_handle() as HANDLE).ok_or(AdminError::Launch(0))
}

/// The server end of one helper's pipe.
pub struct Listener {
    pipe: Arc<Pipe>,
}

impl Listener {
    /// Creates `\\.\pipe\tangram-admin-<id>`: first and only instance, local clients only, protected DACL with the
    /// own user and SYSTEM.
    pub fn create(id: PipeId) -> Result<Self, AdminError> {
        let sid = own_sid_string().ok_or(AdminError::Pipe(last_error()))?;
        let sddl = wide(format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)"));
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `sd` receives a LocalAlloc'ed descriptor, freed below.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(AdminError::Pipe(last_error()));
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let name = wide(id.pipe_name());
        // SAFETY: NUL-terminated name, valid security attributes.
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER,
                BUFFER,
                0,
                &sa,
            )
        };
        let err = last_error();
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(sd) };
        if h == INVALID_HANDLE_VALUE {
            return Err(AdminError::Pipe(err));
        }
        Ok(Self {
            pipe: Arc::new(Pipe(Owned(h))),
        })
    }

    fn h(&self) -> HANDLE {
        self.pipe.0.0
    }

    /// Waits until `helper` is connected, at most until `deadline`. A client with another process id is
    /// disconnected and the wait goes on; if the helper ends first, that is the error.
    pub fn accept(&self, helper: &Process, deadline: Instant) -> Result<(), AdminError> {
        loop {
            self.connect_one(helper, deadline)?;
            let mut pid = 0u32;
            // SAFETY: valid pipe handle, plain out parameter.
            let known = unsafe { GetNamedPipeClientProcessId(self.h(), &mut pid) } != 0;
            if known && pid == helper.pid() {
                return Ok(());
            }
            // Not the process Tangram started: it gets nothing.
            // SAFETY: valid pipe handle.
            unsafe { DisconnectNamedPipe(self.h()) };
        }
    }

    /// One `ConnectNamedPipe`, also ending when the helper ends or the deadline passes.
    fn connect_one(&self, helper: &Process, deadline: Instant) -> Result<(), AdminError> {
        let ev = event().ok_or(AdminError::Pipe(last_error()))?;
        let mut ov = OVERLAPPED {
            hEvent: ev.0,
            ..Default::default()
        };
        // SAFETY: the overlapped structure and the event live until the operation is done (waited for or
        // cancelled and waited for).
        if unsafe { ConnectNamedPipe(self.h(), &mut ov) } != 0 {
            return Ok(());
        }
        match last_error() {
            ERROR_PIPE_CONNECTED => return Ok(()),
            ERROR_IO_PENDING => {}
            e => return Err(AdminError::Pipe(e)),
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let ms = u32::try_from(left.as_millis()).unwrap_or(INFINITE - 1);
        let handles = [ev.0, helper.handle.0];
        // SAFETY: two valid handles.
        let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, ms) };
        let mut n = 0u32;
        if w == WAIT_OBJECT_0 {
            // SAFETY: the operation finished.
            if unsafe { GetOverlappedResult(self.h(), &ov, &mut n, 0) } != 0 {
                return Ok(());
            }
            return Err(AdminError::Pipe(last_error()));
        }
        // SAFETY: cancel this operation and wait until it is done with the structure.
        unsafe {
            CancelIoEx(self.h(), &ov);
            GetOverlappedResult(self.h(), &ov, &mut n, 1);
        }
        if w == WAIT_OBJECT_0 + 1 {
            return Err(AdminError::HelperEnded(helper.exit_code()));
        }
        if w == WAIT_TIMEOUT {
            return Err(AdminError::TimedOut);
        }
        Err(AdminError::Pipe(last_error()))
    }

    /// After [`Listener::accept`]: checks `HELLO` (version and `secret`), answers `WELCOME`, sends `START` and waits
    /// for the shell. The pipe never takes another client after this.
    pub fn handshake(
        self,
        helper: Process,
        secret: &Secret,
        start: impl FnOnce() -> StartSpec,
    ) -> Result<Link, AdminError> {
        let result = self.handshake_steps(secret, start);
        match result {
            Ok(shell_pid) => Ok(Link::new(self.pipe, helper, shell_pid)),
            Err(e) => {
                // SAFETY: valid pipe handle; the helper sees the end and quits.
                unsafe { DisconnectNamedPipe(self.h()) };
                Err(e)
            }
        }
    }

    fn handshake_steps(
        &self,
        secret: &Secret,
        start: impl FnOnce() -> StartSpec,
    ) -> Result<u32, AdminError> {
        let (kind, payload) = self.pipe.read_frame(Some(HANDSHAKE_LIMIT)).map_err(lost)?;
        let payload = Zeroizing::new(payload);
        match FromHost::decode(kind, &payload) {
            Ok(FromHost::Hello { version, secret: s })
                if version == VERSION && s.matches(secret) => {}
            _ => return Err(AdminError::Refused),
        }
        self.pipe
            .write_all(
                &ToHost::Welcome(secret.clone()).encode(),
                Some(HANDSHAKE_LIMIT),
            )
            .map_err(AdminError::Lost)?;
        self.pipe
            .write_all(&ToHost::Start(start()).encode(), Some(HANDSHAKE_LIMIT))
            .map_err(AdminError::Lost)?;
        let (kind, payload) = self.pipe.read_frame(Some(START_LIMIT)).map_err(lost)?;
        match FromHost::decode(kind, &payload) {
            Ok(FromHost::Started { pid }) => Ok(pid),
            Ok(FromHost::Failed { reason }) => Err(AdminError::Shell(reason)),
            _ => Err(AdminError::Refused),
        }
    }
}

/// What the helper reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    /// Bytes the shell wrote.
    Output(Vec<u8>),
    /// The shell ended (`None`: unknown code).
    Exit(Option<u32>),
    /// The connection ended without `EXIT` (helper gone, wrong message, [`Link::kill`]).
    Lost,
}

/// A running admin shell behind its helper. Reading ([`Link::next_event`]) is for one thread; input, size and
/// [`Link::kill`] may come from any thread and never block for long (a sender thread writes).
pub struct Link {
    pipe: Arc<Pipe>,
    helper: Process,
    shell_pid: u32,
    tx: Mutex<Option<Sender<ToHost>>>,
    /// Set when the reader saw the end (`EXIT` or a broken pipe).
    ended: Arc<Ended>,
}

/// The reader saw the end of the session.
#[derive(Default)]
struct Ended {
    done: Mutex<bool>,
    cv: Condvar,
}

impl Ended {
    fn set(&self) {
        *lock(&self.done) = true;
        self.cv.notify_all();
    }

    fn wait(&self, limit: Duration) {
        let g = lock(&self.done);
        let _ = self
            .cv
            .wait_timeout_while(g, limit, |d| !*d)
            .map_err(|e| e.into_inner());
    }
}

impl Link {
    fn new(pipe: Arc<Pipe>, helper: Process, shell_pid: u32) -> Self {
        let (tx, rx) = mpsc::channel();
        let ended = Arc::new(Ended::default());
        let (sender, seen) = (Arc::clone(&pipe), Arc::clone(&ended));
        let spawned = std::thread::Builder::new()
            .name("tangram-admin-send".into())
            .spawn(move || send_loop(&sender, &rx, &seen));
        if spawned.is_err() {
            close(&pipe);
        }
        Self {
            pipe,
            helper,
            shell_pid,
            tx: Mutex::new(Some(tx)),
            ended,
        }
    }

    /// Process id of the shell (in the elevated session).
    pub fn shell_pid(&self) -> u32 {
        self.shell_pid
    }

    /// Process id of the helper.
    pub fn helper_pid(&self) -> u32 {
        self.helper.pid()
    }

    /// The next report of the helper; blocks. After `Exit` or `Lost` nothing more comes.
    pub fn next_event(&self) -> LinkEvent {
        let event = match self.pipe.read_frame(None) {
            Ok((kind, payload)) => match FromHost::decode(kind, &payload) {
                Ok(FromHost::Output(d)) => return LinkEvent::Output(d),
                Ok(FromHost::Exit { code }) => LinkEvent::Exit(code),
                // Anything else now is a protocol error: the session ends.
                _ => LinkEvent::Lost,
            },
            Err(_) => LinkEvent::Lost,
        };
        close(&self.pipe);
        self.ended.set();
        event
    }

    fn send(&self, m: ToHost) -> bool {
        lock(&self.tx).as_ref().is_some_and(|tx| tx.send(m).is_ok())
    }

    /// Sends input to the shell; `false` once the session ended.
    pub fn input(&self, data: &[u8]) -> bool {
        data.is_empty() || self.send(ToHost::Input(data.to_vec()))
    }

    /// The block's size changed.
    pub fn resize(&self, rows: u16, cols: u16) {
        self.send(ToHost::Resize { rows, cols });
    }

    /// Ends the shell and the helper: `KILL`, then the pipe is disconnected (the helper ends on that too; Tangram
    /// cannot end an elevated process itself).
    pub fn kill(&self) {
        if let Some(tx) = lock(&self.tx).take() {
            let _ = tx.send(ToHost::Kill);
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Disconnects the client (the helper's reads and writes fail at once) and ends own pending operations.
fn close(pipe: &Pipe) {
    // SAFETY: valid pipe handle.
    unsafe { DisconnectNamedPipe(pipe.0.0) };
    pipe.cancel();
}

fn send_loop(pipe: &Pipe, rx: &Receiver<ToHost>, ended: &Ended) {
    while let Ok(m) = rx.recv() {
        let kill = matches!(m, ToHost::Kill);
        if pipe.write_all(&m.encode(), Some(WRITE_LIMIT)).is_err() {
            break;
        }
        if kill {
            // Give the helper the time to read it and report the end of the shell.
            ended.wait(KILL_GRACE);
            break;
        }
    }
    // `kill`, the link dropped, or the pipe failed: the session is over.
    close(pipe);
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    };

    fn client(id: &PipeId) -> Pipe {
        let name = wide(id.pipe_name());
        // SAFETY: NUL-terminated name.
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(h, INVALID_HANDLE_VALUE, "error {}", last_error());
        Pipe(Owned(h))
    }

    /// A process that is not this one (and not the client): a short `ping`.
    fn other_process() -> (std::process::Child, Process) {
        let child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "ping -n 6 127.0.0.1 >nul"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let p = Process::open(child.id()).unwrap();
        (child, p)
    }

    #[test]
    fn the_name_is_taken_only_once() {
        let id = PipeId::random().unwrap();
        let _first = Listener::create(id).unwrap();
        assert!(matches!(Listener::create(id), Err(AdminError::Pipe(_))));
    }

    #[test]
    fn a_client_with_another_pid_is_disconnected_and_the_wait_goes_on() {
        let id = PipeId::random().unwrap();
        let l = Listener::create(id).unwrap();
        // The expected helper is another process; this test process connects instead.
        let (mut child, expected) = other_process();
        let c = std::thread::spawn(move || {
            let pipe = client(&id);
            // Disconnected by the server: reading fails, nothing was sent.
            let mut b = [0u8; 1];
            pipe.read_exact(&mut b, Some(Duration::from_secs(5)))
        });
        let r = l.accept(&expected, Instant::now() + Duration::from_millis(1500));
        assert_eq!(r, Err(AdminError::TimedOut));
        assert_eq!(c.join().unwrap(), Err(PipeEnd::Closed));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn the_wait_ends_when_the_helper_ends() {
        let id = PipeId::random().unwrap();
        let l = Listener::create(id).unwrap();
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "exit 7"])
            .spawn()
            .unwrap();
        let p = Process::open(child.id()).unwrap();
        let r = l.accept(&p, Instant::now() + Duration::from_secs(10));
        let _ = child.wait();
        assert_eq!(r, Err(AdminError::HelperEnded(Some(7))));
    }

    #[test]
    fn a_wrong_secret_or_message_is_refused_and_disconnected() {
        let me = || Process::open(std::process::id()).unwrap();
        for hello in [
            FromHost::Hello {
                version: VERSION,
                secret: Secret::random().unwrap(),
            },
            FromHost::Started { pid: 1 },
        ] {
            let id = PipeId::random().unwrap();
            let secret = Secret::random().unwrap();
            let l = Listener::create(id).unwrap();
            let c = std::thread::spawn(move || {
                let pipe = client(&id);
                pipe.write_all(&hello.encode(), None).unwrap();
                // No WELCOME: the server disconnects.
                pipe.read_frame(Some(Duration::from_secs(5)))
            });
            l.accept(&me(), Instant::now() + Duration::from_secs(5))
                .unwrap();
            let r = l.handshake(me(), &secret, StartSpec::default);
            assert!(matches!(r, Err(AdminError::Refused)));
            assert!(matches!(
                c.join().unwrap(),
                Err(FrameError::Pipe(PipeEnd::Closed))
            ));
        }
    }

    #[test]
    fn the_right_secret_gets_welcome_and_start() {
        let id = PipeId::random().unwrap();
        let secret = Secret::random().unwrap();
        let theirs = secret.clone();
        let l = Listener::create(id).unwrap();
        let c = std::thread::spawn(move || {
            let pipe = client(&id);
            pipe.write_all(
                &FromHost::Hello {
                    version: VERSION,
                    secret: theirs.clone(),
                }
                .encode(),
                None,
            )
            .unwrap();
            let (k, p) = pipe.read_frame(Some(Duration::from_secs(5))).unwrap();
            assert!(matches!(ToHost::decode(k, &p), Ok(ToHost::Welcome(s)) if s.matches(&theirs)));
            let (k, p) = pipe.read_frame(Some(Duration::from_secs(5))).unwrap();
            assert!(matches!(ToHost::decode(k, &p), Ok(ToHost::Start(s)) if s.rows == 5));
            pipe.write_all(&FromHost::Started { pid: 99 }.encode(), None)
                .unwrap();
            pipe.write_all(&FromHost::Output(b"hi".to_vec()).encode(), None)
                .unwrap();
            let (k, p) = pipe.read_frame(Some(Duration::from_secs(5))).unwrap();
            assert!(matches!(ToHost::decode(k, &p), Ok(ToHost::Input(d)) if d == b"x"));
            let (k, p) = pipe.read_frame(Some(Duration::from_secs(5))).unwrap();
            assert!(matches!(ToHost::decode(k, &p), Ok(ToHost::Kill)));
            // Then the server disconnects.
            pipe.read_frame(Some(Duration::from_secs(5)))
        });
        let me = || Process::open(std::process::id()).unwrap();
        l.accept(&me(), Instant::now() + Duration::from_secs(5))
            .unwrap();
        let link = l
            .handshake(me(), &secret, || StartSpec {
                rows: 5,
                cols: 9,
                ..StartSpec::default()
            })
            .unwrap();
        assert_eq!(link.shell_pid(), 99);
        assert_eq!(link.next_event(), LinkEvent::Output(b"hi".to_vec()));
        assert!(link.input(b"x"));
        link.kill();
        assert!(!link.input(b"y"));
        assert!(matches!(
            c.join().unwrap(),
            Err(FrameError::Pipe(PipeEnd::Closed))
        ));
        assert_eq!(link.next_event(), LinkEvent::Lost);
    }
}
