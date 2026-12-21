//! The local `tt` of an output stream: `befehl | tt view` sends standard input,
//! `tt view -- befehl …` starts the command and sends both of its channels, as frames of
//! `tangram_proto::pipe` on the instance's pipe (Windows) or socket (Unix).
//!
//! - The command starts only once the instance took the stream; it gets no input (`stdin` is
//!   empty) and, on Windows, no window of its own. Exit code of `tt`: the command's (128 +
//!   signal on Unix), 0 for a pipe, 1 on an error or when the block was closed, 2 wrong use.
//! - Closing the block closes the connection: a watcher thread sees that, ends the command
//!   (Windows: the whole process tree through a job object; Unix: `SIGTERM` to the command),
//!   says so and ends `tt` at once, also while the command is silent or the pipe waits.
//! - After its end frame `tt` waits (at most [`ACK_LIMIT`]) for the instance's acknowledgement,
//!   so that nothing is lost when it ends.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tangram_i18n::{Text, t};
use tangram_proto::pipe::{self, Frame, FrameReader, StreamEnd};

use super::client::{EXIT_ERROR, EXIT_USAGE, say};
use super::transport::{self, SendError};
use super::{IpcError, Op, Request, StreamInfo};

/// How long `tt` waits for the acknowledgement of its end frame.
const ACK_LIMIT: Duration = Duration::from_secs(10);

/// The connection of an accepted stream: one end writes frames, a clone is read by the watcher.
trait Conn: Read + Write + Send + Sized + 'static {
    fn try_clone(&self) -> std::io::Result<Self>;
}

#[cfg(windows)]
impl Conn for transport::ClientPipe {
    fn try_clone(&self) -> std::io::Result<Self> {
        transport::ClientPipe::try_clone(self)
    }
}

#[cfg(unix)]
impl Conn for std::os::unix::net::UnixStream {
    fn try_clone(&self) -> std::io::Result<Self> {
        std::os::unix::net::UnixStream::try_clone(self)
    }
}

/// `befehl | tt view` (`None`) or `tt view -- befehl …`: returns the exit code.
pub(crate) fn run(command: Option<Vec<String>>) -> i32 {
    // Before any handle is opened: a stale standard handle value from the caller could
    // otherwise match the pipe opened here.
    super::client::prepare_console();
    if command.as_ref().is_some_and(Vec::is_empty) {
        say(&super::UsageText::text(&super::Usage::MissingCommand).resolve());
        return EXIT_USAGE;
    }
    let title = command
        .as_deref()
        .map(pipe::command_title)
        .map(|t| pipe::clean_title(&t))
        .unwrap_or_default();
    let req = Request {
        stream: Some(StreamInfo {
            command: command.is_some(),
            title,
        }),
        ..Request::new(Op::Stream, String::new())
    };
    let (reply, conn) = match transport::send_stream(&super::state_dir(), &req) {
        Ok(r) => r,
        // An instance is needed: the output has nowhere to go before its window is there.
        Err(SendError::NoInstance) => {
            say(&format!("tt: {}", t::tt_stream::no_instance().resolve()));
            return EXIT_ERROR;
        }
        // An older instance on Unix closes without an answer.
        Err(SendError::Failed(e @ (IpcError::InvalidReply(_) | IpcError::NoAnswerDetail(_)))) => {
            say(&format!(
                "tt: {}",
                t::tt_stream::instance_too_old(e.text()).resolve()
            ));
            return EXIT_ERROR;
        }
        Err(SendError::Failed(e)) => {
            say(&format!("tt: {}", e.text().resolve()));
            return EXIT_ERROR;
        }
    };
    if !reply.stream {
        let detail = Text::data(reply.error.unwrap_or_default());
        say(&format!(
            "tt: {}",
            t::tt_stream::instance_too_old(detail).resolve()
        ));
        return EXIT_ERROR;
    }
    if !reply.ok {
        say(&format!("tt: {}", reply.error.unwrap_or_default()));
        return EXIT_ERROR;
    }
    send(conn, command)
}

/// Sends the stream on the accepted connection; returns the exit code.
fn send<C: Conn>(conn: C, command: Option<Vec<String>>) -> i32 {
    // The command starts only now that the instance takes its output.
    let mut child = None;
    let mut job = None;
    if let Some(cmd) = &command {
        let Some((prog, args)) = cmd.split_first() else {
            return EXIT_USAGE;
        };
        // Windows: found like cmd finds it (`npm` → `npm.cmd`, started through cmd).
        #[cfg(windows)]
        let mut c = Command::new(
            super::resolve::find_here(prog).unwrap_or_else(|| std::path::PathBuf::from(prog)),
        );
        #[cfg(not(windows))]
        let mut c = Command::new(prog);
        c.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        kill::prepare(&mut c);
        match c.spawn() {
            Ok(ch) => {
                job = kill::Tree::of(&ch);
                child = Some(ch);
            }
            Err(e) => {
                say(&t::tt_stream::not_started(
                    Text::data(prog.as_str()),
                    Text::data(e.to_string()),
                )
                .resolve());
                // Tell the block why it ends.
                let mut w = conn;
                let _ = w.write_all(&Frame::End(StreamEnd::Exit(127)).to_bytes());
                return 127;
            }
        }
    }
    let tree = Arc::new(KillOnClose {
        pid: child.as_ref().map_or(0, Child::id),
        job,
    });
    let finished = Arc::new(AtomicBool::new(false));
    let (ack_tx, ack_rx) = mpsc::channel::<()>();
    // The watcher: the acknowledgement after the end, or the end of the connection (the block was
    // closed).
    match conn.try_clone() {
        Ok(mut r) => {
            let (watched, finished) = (Arc::clone(&tree), Arc::clone(&finished));
            let started = std::thread::Builder::new()
                .name("tt-watch".into())
                .stack_size(64 * 1024)
                .spawn(move || {
                    let mut frames = FrameReader::new();
                    loop {
                        match pipe::read_frame(&mut r, &mut frames) {
                            Ok(Some(Frame::Ack)) => {
                                let _ = ack_tx.send(());
                                return;
                            }
                            Ok(Some(_)) => {}
                            Ok(None) | Err(_) => break,
                        }
                    }
                    if !finished.load(Ordering::Acquire) {
                        watched.closed();
                    }
                });
            if let Err(e) = started {
                say(&t::tt_stream::send_failed(Text::data(e.to_string())).resolve());
                tree.end();
                return EXIT_ERROR;
            }
        }
        Err(e) => {
            say(&t::tt_stream::send_failed(Text::data(e.to_string())).resolve());
            tree.end();
            return EXIT_ERROR;
        }
    }
    let mut w = conn;
    let mut out = |f: &Frame| w.write_all(&f.to_bytes());
    let sent = match child.as_mut() {
        Some(c) => pipe::forward_child(c, &mut out),
        None => pipe::forward_input(&mut std::io::stdin().lock(), &mut out),
    };
    let end = match sent {
        Ok(end) => end,
        Err(_) => tree.closed(),
    };
    finished.store(true, Ordering::Release);
    if out(&Frame::End(end)).is_ok() {
        let _ = ack_rx.recv_timeout(ACK_LIMIT);
    }
    tree.keep();
    end.exit_code()
}

/// The command of a stream and how to end it when the block is closed.
struct KillOnClose {
    pid: u32,
    job: Option<kill::Tree>,
}

impl KillOnClose {
    /// The block was closed: end the command, say so, leave with exit code 1.
    fn closed(&self) -> ! {
        self.end();
        say(&t::tt_stream::closed().resolve());
        std::process::exit(EXIT_ERROR)
    }

    fn end(&self) {
        match &self.job {
            Some(j) => j.kill(),
            None => kill::pid(self.pid),
        }
    }

    /// The command ended by itself: what it left running stays.
    fn keep(&self) {
        if let Some(j) = &self.job {
            j.release();
        }
    }
}

#[cfg(windows)]
mod kill {
    //! A job object that ends the whole process tree of the command (also when `tt` itself ends,
    //! e.g. by Ctrl+C in the shell: the job closes with `tt`).

    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// `CREATE_NO_WINDOW`: a console program gets a console without a window (tt itself is a GUI
    /// program and may have none to share).
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub(super) fn prepare(c: &mut Command) {
        c.creation_flags(CREATE_NO_WINDOW);
    }

    pub(super) struct Tree(HANDLE);

    // SAFETY: a kernel handle may be used from any thread.
    unsafe impl Send for Tree {}
    // SAFETY: the job calls below are thread-safe.
    unsafe impl Sync for Tree {}

    fn set_kill_on_close(job: HANDLE, on: bool) -> bool {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        if on {
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        // SAFETY: valid job handle, a structure of the given size.
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
        }
    }

    impl Tree {
        /// The process tree of `child` (what it starts from now on belongs to it too). `None`:
        /// no job (then only the command itself is ended).
        pub(super) fn of(child: &Child) -> Option<Self> {
            // SAFETY: unnamed job, default security.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return None;
            }
            let tree = Self(job);
            if !set_kill_on_close(job, true) {
                return None;
            }
            // SAFETY: valid handles; the child's handle stays owned by `child`.
            if unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } == 0 {
                return None;
            }
            Some(tree)
        }

        pub(super) fn kill(&self) {
            // SAFETY: valid job handle.
            unsafe { TerminateJobObject(self.0, 1) };
        }

        /// The command ended by itself: processes it left running are not ended with `tt`.
        pub(super) fn release(&self) {
            set_kill_on_close(self.0, false);
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            // SAFETY: owned handle, not used after this.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Without a job: the command itself.
    pub(super) fn pid(pid: u32) {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        if pid == 0 {
            return;
        }
        // SAFETY: terminate rights only; the handle is closed below.
        let h = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if !h.is_null() {
            // SAFETY: valid process handle, closed after use.
            unsafe {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }
}

#[cfg(unix)]
mod kill {
    //! `SIGTERM` to the command; what it started in the background may outlive it.

    use std::process::{Child, Command};

    pub(super) fn prepare(_c: &mut Command) {}

    pub(super) struct Tree;

    impl Tree {
        pub(super) fn of(_child: &Child) -> Option<Self> {
            None
        }

        pub(super) fn kill(&self) {}

        pub(super) fn release(&self) {}
    }

    pub(super) fn pid(pid: u32) {
        if let Ok(p) = libc::pid_t::try_from(pid)
            && p > 0
        {
            // SAFETY: plain signal to our own child.
            unsafe { libc::kill(p, libc::SIGTERM) };
        }
    }
}
