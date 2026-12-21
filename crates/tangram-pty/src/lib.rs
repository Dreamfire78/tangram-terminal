//! Pseudo-terminal wrapper for Tangram (ConPTY on Windows, `openpty` on Unix).
//!
//! The crate has no UI and no terminal emulation. It starts a program in a
//! pseudo-terminal and exposes:
//!
//! * a blocking [`Read`] handle for the program's output ([`Pty::take_reader`]),
//!   meant to be driven from a dedicated thread,
//! * [`Pty::write`] and [`Pty::resize`], callable from any thread (`&self`),
//! * process control: [`Pty::process_id`], [`Pty::kill`], [`Pty::try_wait`],
//!   [`Pty::wait_timeout`],
//! * [`child_programs`]: which programs a process (the shell) is running right now.
//!
//! # End of output
//!
//! On Windows the output pipe of a ConPTY only reports EOF after the
//! pseudo-console is closed, which does not happen on its own when the child
//! exits. This crate runs a watcher thread per [`Pty`] that waits for the
//! child and then releases the pseudo-console, so the reader gets EOF after
//! the last output on every platform.
//!
//! # Host terminal must answer queries (Windows)
//!
//! At startup ConPTY emits `ESC [ 6 n` (cursor position request) and stalls
//! the child until the host answers with `ESC [ row ; col R`. A terminal
//! emulator does this anyway; a consumer that only pipes bytes must reply
//! itself (write `ESC [ 1 ; 1 R` via [`Pty::write`]), or the session hangs.
//!
//! # Typical use
//!
//! ```no_run
//! use std::io::Read;
//! use tangram_pty::{CommandSpec, PtySize, spawn};
//!
//! let pty = spawn(&CommandSpec::default_shell(), PtySize::new(24, 80))?;
//! let mut reader = pty.take_reader()?;
//! std::thread::spawn(move || {
//!     let mut buf = [0u8; 4096];
//!     while let Ok(n) = reader.read(&mut buf) {
//!         if n == 0 { break; } // child exited, all output delivered
//!         // feed &buf[..n] to the terminal emulator
//!     }
//! });
//! pty.write(b"echo hi\r")?;
//! pty.resize(PtySize::new(40, 120))?;
//! # Ok::<(), tangram_pty::PtyError>(())
//! ```
//!
//! Dropping the [`Pty`] kills the child (if still running).

#![warn(missing_docs)]

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, native_pty_system};

mod cmdline;
#[cfg(unix)]
mod login;
mod procs;
#[cfg(windows)]
mod resolve;
pub use cmdline::{RunningProgram, on_process_exit, running_program};
#[cfg(unix)]
pub use login::{login_shell, passwd_shell};
pub use procs::child_programs;

/// Terminal size in character cells (pixel size is optional and only a hint).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    /// Number of rows (lines).
    pub rows: u16,
    /// Number of columns.
    pub cols: u16,
    /// Width in pixels, `0` if unknown.
    pub pixel_width: u16,
    /// Height in pixels, `0` if unknown.
    pub pixel_height: u16,
}

impl PtySize {
    /// Size in cells, without pixel information.
    pub const fn new(rows: u16, cols: u16) -> Self {
        Self {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }
    }

    fn to_native(self) -> portable_pty::PtySize {
        portable_pty::PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.pixel_width,
            pixel_height: self.pixel_height,
        }
    }
}

impl Default for PtySize {
    fn default() -> Self {
        Self::new(24, 80)
    }
}

/// What to start inside the pseudo-terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// Program to run (looked up in `PATH` if not absolute).
    pub program: OsString,
    /// Arguments, without the program name.
    pub args: Vec<OsString>,
    /// Working directory; `None` inherits the current one.
    pub cwd: Option<PathBuf>,
    /// Extra environment variables. They override the inherited environment
    /// and the `TERM`/`COLORTERM` defaults that [`spawn`] sets.
    pub env: Vec<(OsString, OsString)>,
}

impl CommandSpec {
    /// A command without arguments, working directory or extra environment.
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        }
    }

    /// The user's interactive shell: `powershell.exe -NoLogo` on Windows,
    /// the login shell ([`login_shell`]: `$SHELL`, the user database, `/bin/sh`) with `-l` on
    /// Unix.
    ///
    /// `TERM=xterm-256color` and `COLORTERM=truecolor` are set.
    pub fn default_shell() -> Self {
        let mut spec;
        #[cfg(windows)]
        {
            spec = Self::new("powershell.exe");
            spec.args.push("-NoLogo".into());
        }
        #[cfg(not(windows))]
        {
            spec = Self::new(login::login_shell());
            spec.args.push("-l".into());
        }
        spec.env.push(("TERM".into(), "xterm-256color".into()));
        spec.env.push(("COLORTERM".into(), "truecolor".into()));
        spec
    }

    /// Appends one argument.
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Sets the working directory.
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Sets one environment variable.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

/// Errors from this crate.
#[derive(Debug)]
pub enum PtyError {
    /// The pseudo-terminal could not be created.
    Open(String),
    /// The program could not be started (e.g. not found).
    Spawn {
        /// The program that was requested.
        program: String,
        /// Underlying reason.
        reason: String,
    },
    /// The reader was already taken.
    ReaderTaken,
    /// The session has ended; the pseudo-terminal is released.
    Closed,
    /// I/O error while writing or resizing.
    Io(std::io::Error),
    /// Other backend error.
    Other(String),
}

impl std::fmt::Display for PtyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtyError::Open(e) => write!(f, "cannot create pseudo-terminal: {e}"),
            PtyError::Spawn { program, reason } => {
                write!(f, "cannot start `{program}`: {reason}")
            }
            PtyError::ReaderTaken => write!(f, "the output reader was already taken"),
            PtyError::Closed => write!(f, "the pseudo-terminal session has ended"),
            PtyError::Io(e) => write!(f, "pseudo-terminal I/O error: {e}"),
            PtyError::Other(e) => write!(f, "pseudo-terminal error: {e}"),
        }
    }
}

impl std::error::Error for PtyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PtyError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for PtyError {
    fn from(e: std::io::Error) -> Self {
        PtyError::Io(e)
    }
}

/// State shared between the [`Pty`] and its watcher thread.
struct Shared {
    /// Exit code once the child has ended.
    exit: Mutex<Option<u32>>,
    exited: Condvar,
    /// The pseudo-terminal master; released by the watcher after exit.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
}

use tangram_base::lock;

/// A running program in a pseudo-terminal.
///
/// All methods take `&self` and the type is `Send + Sync`, so it can be shared
/// (e.g. in an `Arc`) between the UI thread and others. Dropping it kills the
/// child process.
pub struct Pty {
    shared: Arc<Shared>,
    reader: Mutex<Option<Box<dyn Read + Send>>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pid: Option<u32>,
}

/// Starts `spec` in a new pseudo-terminal of the given size.
///
/// `TERM=xterm-256color` and `COLORTERM=truecolor` are set unless `spec.env`
/// overrides them.
pub fn spawn(spec: &CommandSpec, size: PtySize) -> Result<Pty, PtyError> {
    // Windows: resolve the program here, never against this process's current folder (SA-04).
    #[cfg(windows)]
    let program = resolve::resolve(
        &spec.program,
        resolve::env_value(&spec.env, "PATH").as_deref(),
        resolve::env_value(&spec.env, "PATHEXT").as_deref(),
        resolve::system_dir().as_deref(),
        &|p: &std::path::Path| p.is_file(),
    )
    .ok_or_else(|| PtyError::Spawn {
        program: spec.program.to_string_lossy().into_owned(),
        // ERROR_FILE_NOT_FOUND: the system's own text, as when `CreateProcessW` finds nothing.
        reason: std::io::Error::from_raw_os_error(2).to_string(),
    })?;
    #[cfg(not(windows))]
    let program = &spec.program;
    let pair = native_pty_system()
        .openpty(size.to_native())
        .map_err(|e| PtyError::Open(e.to_string()))?;

    let mut cmd = CommandBuilder::new(program);
    cmd.args(&spec.args);
    if let Some(cwd) = &spec.cwd {
        cmd.cwd(cwd);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

    let mut child = pair.slave.spawn_command(cmd).map_err(|e| PtyError::Spawn {
        program: spec.program.to_string_lossy().into_owned(),
        reason: e.to_string(),
    })?;
    // The slave end must not stay open in this process (matters on Unix for EOF).
    drop(pair.slave);

    let master = pair.master;
    let reader = master
        .try_clone_reader()
        .map_err(|e| PtyError::Open(e.to_string()))?;
    let writer = master
        .take_writer()
        .map_err(|e| PtyError::Open(e.to_string()))?;
    let killer = child.clone_killer();
    let pid = child.process_id();

    let shared = Arc::new(Shared {
        exit: Mutex::new(None),
        exited: Condvar::new(),
        master: Mutex::new(Some(master)),
    });

    let watcher = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("tangram-pty-watcher".into())
        .spawn(move || {
            let code = child.wait().map(|s| s.exit_code()).unwrap_or(u32::MAX);
            *lock(&watcher.exit) = Some(code);
            watcher.exited.notify_all();
            // Release the pseudo-console so the reader sees EOF (ConPTY needs this).
            // It flushes pending output first, so nothing is lost.
            drop(lock(&watcher.master).take());
        })
        .map_err(|e| PtyError::Other(format!("cannot start watcher thread: {e}")))?;

    Ok(Pty {
        shared,
        reader: Mutex::new(Some(reader)),
        writer: Mutex::new(writer),
        killer: Mutex::new(killer),
        pid,
    })
}

impl Pty {
    /// Takes the output reader (once). Run it in its own thread: `read`
    /// blocks until output arrives and returns `Ok(0)` (or an error) after the
    /// child has exited and all output was delivered.
    pub fn take_reader(&self) -> Result<Box<dyn Read + Send>, PtyError> {
        lock(&self.reader).take().ok_or(PtyError::ReaderTaken)
    }

    /// Sends input (keystrokes, pasted text) to the program.
    pub fn write(&self, data: &[u8]) -> Result<(), PtyError> {
        let mut w = lock(&self.writer);
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    /// Changes the terminal size. Fails with [`PtyError::Closed`] after the
    /// session has ended.
    pub fn resize(&self, size: PtySize) -> Result<(), PtyError> {
        match lock(&self.shared.master).as_ref() {
            Some(m) => m
                .resize(size.to_native())
                .map_err(|e| PtyError::Other(e.to_string())),
            None => Err(PtyError::Closed),
        }
    }

    /// Process id of the child, if known.
    pub fn process_id(&self) -> Option<u32> {
        self.pid
    }

    /// Asks the OS to terminate the child (only this process, through its own handle: never the programs that
    /// [`child_programs`] lists, whose ids could belong to unrelated processes). Not an error if it already ended.
    pub fn kill(&self) -> Result<(), PtyError> {
        if self.try_wait().is_some() {
            return Ok(());
        }
        let res = lock(&self.killer).kill();
        // portable-pty 0.9 reports an error on Windows even when TerminateProcess
        // succeeded (inverted result check), so judge by the outcome instead.
        match res {
            Ok(()) => Ok(()),
            Err(e) => match self.wait_timeout(Duration::from_secs(2)) {
                Some(_) => Ok(()),
                None => Err(PtyError::Io(e)),
            },
        }
    }

    /// Exit code if the child has ended, `None` while it runs. Never blocks.
    /// (`u32::MAX` if the status could not be determined.)
    pub fn try_wait(&self) -> Option<u32> {
        *lock(&self.shared.exit)
    }

    /// Waits up to `timeout` for the child to end and returns its exit code.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<u32> {
        let deadline = Instant::now() + timeout;
        let mut guard = lock(&self.shared.exit);
        loop {
            if guard.is_some() {
                return *guard;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            guard = self
                .shared
                .exited
                .wait_timeout(guard, left)
                .map(|(g, _)| g)
                .unwrap_or_else(|e| e.into_inner().0);
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // Best effort; the watcher thread releases the pseudo-terminal once the
        // child is gone. We do not join it, so dropping never blocks.
        let _ = self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Duration = Duration::from_secs(20);

    #[cfg(windows)]
    fn echo_spec() -> CommandSpec {
        CommandSpec::new("cmd.exe").arg("/c").arg("echo hello")
    }
    #[cfg(unix)]
    fn echo_spec() -> CommandSpec {
        CommandSpec::new("sh").arg("-c").arg("echo hello")
    }

    #[cfg(windows)]
    fn exit_spec(code: u32) -> CommandSpec {
        CommandSpec::new("cmd.exe")
            .arg("/c")
            .arg(format!("exit {code}"))
    }
    #[cfg(unix)]
    fn exit_spec(code: u32) -> CommandSpec {
        CommandSpec::new("sh").arg("-c").arg(format!("exit {code}"))
    }

    #[cfg(windows)]
    fn sleep_spec() -> CommandSpec {
        CommandSpec::new("cmd.exe")
            .arg("/c")
            .arg("ping -n 60 127.0.0.1 >nul")
    }
    #[cfg(unix)]
    fn sleep_spec() -> CommandSpec {
        CommandSpec::new("sh").arg("-c").arg("sleep 60")
    }

    #[cfg(windows)]
    fn cat_spec() -> CommandSpec {
        CommandSpec::new("cmd.exe")
    }
    #[cfg(unix)]
    fn cat_spec() -> CommandSpec {
        CommandSpec::new("cat")
    }

    /// Reads in a thread until EOF/error; sends chunks over a channel.
    ///
    /// ConPTY asks the host terminal for the cursor position (`ESC [ 6 n`) at
    /// startup and stalls until it gets an answer; a real emulator answers, so
    /// the tests do as well.
    fn pump(pty: &Arc<Pty>) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let mut r = pty.take_reader().unwrap();
        let pty = Arc::clone(pty);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = pty.write(b"\x1b[1;1R");
                }
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        rx
    }

    /// Collects output until `pred` matches or the timeout expires.
    fn read_until(
        rx: &std::sync::mpsc::Receiver<Vec<u8>>,
        pred: impl Fn(&str) -> bool,
    ) -> (String, bool) {
        let deadline = Instant::now() + T;
        let mut out = Vec::new();
        loop {
            let text = String::from_utf8_lossy(&out).into_owned();
            if pred(&text) {
                return (text, true);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(c) => out.extend(c),
                Err(_) => return (String::from_utf8_lossy(&out).into_owned(), false),
            }
        }
    }

    #[test]
    fn reads_output_and_eof() {
        let pty = Arc::new(spawn(&echo_spec(), PtySize::default()).unwrap());
        let rx = pump(&pty);
        let (text, ok) = read_until(&rx, |_| false); // read to EOF (channel disconnect)
        assert!(!ok);
        assert!(text.contains("hello"), "output was: {text:?}");
        // The channel disconnected within the timeout => the reader saw EOF.
        assert!(matches!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
        assert_eq!(pty.wait_timeout(T), Some(0));
    }

    #[test]
    fn nonzero_exit_code() {
        let pty = Arc::new(spawn(&exit_spec(3), PtySize::default()).unwrap());
        let _rx = pump(&pty);
        assert_eq!(pty.wait_timeout(T), Some(3));
        assert_eq!(pty.try_wait(), Some(3));
    }

    #[test]
    fn resize_works_while_running_and_fails_after_end() {
        let pty = Arc::new(spawn(&sleep_spec(), PtySize::new(24, 80)).unwrap());
        pty.resize(PtySize::new(40, 120)).unwrap();
        assert!(pty.process_id().is_some());
        assert_eq!(pty.try_wait(), None);
        pty.kill().unwrap();
        assert!(pty.wait_timeout(T).is_some());
        // The watcher releases the master right after the exit code is stored.
        let deadline = Instant::now() + T;
        while !matches!(pty.resize(PtySize::new(10, 10)), Err(PtyError::Closed)) {
            assert!(Instant::now() < deadline, "master never released");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn write_input_and_read_echo() {
        let pty = Arc::new(spawn(&cat_spec(), PtySize::default()).unwrap());
        let rx = pump(&pty);
        pty.write(b"tangram-marker-42\r").unwrap();
        let (text, ok) = read_until(&rx, |t| t.contains("tangram-marker-42"));
        assert!(ok, "output was: {text:?}");
        pty.kill().unwrap();
    }

    #[test]
    fn drop_kills_running_process() {
        let pty = Arc::new(spawn(&sleep_spec(), PtySize::default()).unwrap());
        let pid = pty.process_id().unwrap();
        let shared = Arc::clone(&pty.shared);
        drop(pty);
        let deadline = Instant::now() + T;
        while lock(&shared.exit).is_none() {
            assert!(Instant::now() < deadline, "child {pid} still running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn missing_program_is_reported() {
        let err = spawn(
            &CommandSpec::new("tangram-no-such-program-xyz"),
            PtySize::default(),
        )
        .err()
        .unwrap();
        assert!(matches!(err, PtyError::Spawn { .. }));
        assert!(err.to_string().contains("tangram-no-such-program-xyz"));
    }

    #[test]
    fn reader_can_only_be_taken_once() {
        let pty = Arc::new(spawn(&echo_spec(), PtySize::default()).unwrap());
        let _r = pty.take_reader().unwrap();
        assert!(matches!(pty.take_reader(), Err(PtyError::ReaderTaken)));
    }

    #[test]
    fn default_shell_sets_term() {
        let s = CommandSpec::default_shell();
        assert!(
            s.env
                .iter()
                .any(|(k, v)| k == "TERM" && v == "xterm-256color")
        );
        assert!(
            s.env
                .iter()
                .any(|(k, v)| k == "COLORTERM" && v == "truecolor")
        );
    }

    /// `sleep_spec` runs a command inside a shell: the shell reports it as running program.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn child_programs_of_a_shell() {
        let pty = Arc::new(spawn(&sleep_spec(), PtySize::new(24, 80)).unwrap());
        let _rx = pump(&pty);
        let pid = pty.process_id().unwrap();
        let deadline = Instant::now() + T;
        let expected = if cfg!(windows) { "ping" } else { "sleep" };
        // Wait for the expected program itself: other children (start-up helpers of the shell)
        // can show up first, so "any child" is not a safe signal.
        let mut found = Vec::new();
        while Instant::now() < deadline {
            found = child_programs(pid).unwrap();
            if found
                .iter()
                .any(|n| n.to_ascii_lowercase().contains(expected))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            found
                .iter()
                .any(|n| n.to_ascii_lowercase().contains(expected)),
            "{found:?}"
        );
        pty.kill().unwrap();
    }

    /// The command line of the running program, as typed (no folder, no `.exe`).
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn running_command_line_of_a_shell() {
        let pty = Arc::new(spawn(&sleep_spec(), PtySize::new(24, 80)).unwrap());
        let _rx = pump(&pty);
        let pid = pty.process_id().unwrap();
        let deadline = Instant::now() + T;
        let expected = if cfg!(windows) {
            "ping -n 60 127.0.0.1"
        } else {
            "sleep 60"
        };
        // Wait for the expected program itself, not for "some child": start-up helpers of the
        // shell can show up first (same pattern as the local start).
        let mut line = String::new();
        while Instant::now() < deadline {
            line = running_program(pid)
                .map(|p| p.command_line)
                .unwrap_or_default();
            if line.to_ascii_lowercase().ends_with(expected) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(line.to_ascii_lowercase().ends_with(expected), "{line:?}");
        pty.kill().unwrap();
    }

    #[test]
    fn pty_is_send_and_sync() {
        fn assert_ss<T: Send + Sync>() {}
        assert_ss::<Pty>();
    }
}
