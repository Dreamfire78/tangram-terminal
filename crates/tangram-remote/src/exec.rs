//! Running commands on the target: the [`Exec`] trait (SSH exec channels of `tangram-ssh` in the program, fakes and
//! local processes in tests) and [`run`], which feeds a command, collects its output and always ends it within a
//! deadline (an exec channel whose output nobody reads would stall the whole SSH connection).

use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tangram_proto::{TransportControl, TransportExit};
use tangram_ssh::{
    ConnectionKey, DisconnectReason, ExecHandle, ExecOptions, OpenFailure, ShellExit, SshManager,
    StderrUpdate,
};

/// Byte streams of a running command.
pub type Io = (Box<dyn Read + Send>, Box<dyn Write + Send>);

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// Ended with this exit code (0: success).
    Code(u32),
    /// Killed, closed without status, connection ended.
    Other(ChannelEnd),
}

/// How a channel ended without an exit code (as data: the program words it, `Display` is English for logs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelEnd {
    /// Killed by this signal (name without `SIG`, e.g. `TERM`).
    Signal(String),
    /// Closed without an exit status.
    Closed,
    /// The SSH connection ended.
    Disconnected(Box<DisconnectReason>),
    /// The server refused the channel or the command.
    OpenFailed(OpenFailure),
}

impl std::fmt::Display for ChannelEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChannelEnd::Signal(name) => write!(f, "signal {name}"),
            ChannelEnd::Closed => f.write_str("closed"),
            ChannelEnd::Disconnected(r) => write!(f, "disconnected: {r:?}"),
            ChannelEnd::OpenFailed(m) => write!(f, "open failed: {m}"),
        }
    }
}

/// A command started on the target.
pub trait Channel: Send + Sync {
    /// stdout and stdin, once.
    fn take_io(&self) -> Option<Io>;
    /// Ends the command's channel at once; blocked reads end, writes fail.
    fn close(&self);
    /// Waits up to `timeout` for the end.
    fn wait_exit(&self, timeout: Duration) -> Option<Exit>;
    /// The end of what it wrote to stderr.
    fn stderr(&self) -> String;
    /// Waits up to `timeout` for stderr bytes after position `seen` (bytes already handled) or for the end of the
    /// command ([`tangram_ssh::ExecHandle::wait_stderr`]). Needed only for starting as another user
    /// ([`crate::run_as`]); the default reports no stderr at all and only the end, which makes that start fail
    /// closed (no prompt is ever seen, so no password is ever sent).
    fn wait_stderr(&self, seen: u64, timeout: Duration) -> StderrUpdate {
        let ended = self.wait_exit(timeout).is_some();
        StderrUpdate {
            total: seen,
            ended,
            ..StderrUpdate::default()
        }
    }
}

/// Starts commands on the connection `key` (no PTY). Must return at once; a failure shows up as an ended
/// channel.
pub trait Exec: Send + Sync {
    /// Starts `command` on connection `key` and returns its channel.
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn Channel>;
}

/// [`Exec`] over the SSH connections of a [`SshManager`] (only connected ones: no login dialog is ever caused).
pub struct SshExec(pub Arc<SshManager>);

struct SshChannel(ExecHandle);

impl Channel for SshChannel {
    fn take_io(&self) -> Option<Io> {
        let (r, w) = self.0.take_io()?;
        Some((Box::new(r), Box::new(w)))
    }

    fn close(&self) {
        self.0.close();
    }

    fn wait_exit(&self, timeout: Duration) -> Option<Exit> {
        Some(match self.0.wait_exit(timeout)? {
            ShellExit::Code(c) => Exit::Code(c),
            ShellExit::Signal { name, .. } => Exit::Other(ChannelEnd::Signal(name)),
            ShellExit::Closed => Exit::Other(ChannelEnd::Closed),
            ShellExit::Disconnected(r) => Exit::Other(ChannelEnd::Disconnected(Box::new(r))),
            ShellExit::OpenFailed(m) => Exit::Other(ChannelEnd::OpenFailed(m)),
        })
    }

    fn stderr(&self) -> String {
        self.0.stderr().text()
    }

    fn wait_stderr(&self, seen: u64, timeout: Duration) -> StderrUpdate {
        self.0.wait_stderr(seen, timeout)
    }
}

impl Exec for SshExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn Channel> {
        Arc::new(SshChannel(self.0.open_exec(key, ExecOptions::new(command))))
    }
}

/// [`TransportControl`] for the handshake of `tangram-proto` over a [`Channel`].
pub struct ChannelCtl(pub Arc<dyn Channel>);

impl TransportControl for ChannelCtl {
    fn shutdown(&self) {
        self.0.close();
    }

    fn exit(&self, wait: Duration) -> Option<TransportExit> {
        let code = match self.0.wait_exit(wait)? {
            Exit::Code(c) => Some(c),
            Exit::Other(_) => None,
        };
        Some(TransportExit {
            code,
            stderr: self.0.stderr(),
        })
    }
}

/// What a finished command produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Everything the command wrote to stdout.
    pub stdout: Vec<u8>,
    /// `None`: the command did not end in time after its output ended, or ended without a code.
    pub exit: Option<Exit>,
    /// The end of what the command wrote to stderr, as text.
    pub stderr: String,
    /// Writing stdin failed (the command ended early).
    pub input_failed: bool,
}

impl Output {
    /// The exit code; `None` if the command ended without one.
    pub fn code(&self) -> Option<u32> {
        match self.exit {
            Some(Exit::Code(c)) => Some(c),
            _ => None,
        }
    }
}

/// The command did not finish within the deadline (it was closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedOut;

/// Most stdout kept (scripts print a few lines).
const STDOUT_MAX: usize = 64 * 1024;
/// Chunk for writing stdin.
const WRITE_CHUNK: usize = 64 * 1024;

/// Runs a started command: writes `input` (then end of input), reads stdout to the end and waits for the exit
/// status, all within `timeout`. On the deadline the channel is closed. Blocks; call it on a worker thread.
pub fn run(
    ch: &Arc<dyn Channel>,
    input: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<Output, TimedOut> {
    let deadline = Instant::now() + timeout;
    let Some((mut reader, mut writer)) = ch.take_io() else {
        return Ok(Output {
            stdout: Vec::new(),
            exit: ch.wait_exit(Duration::ZERO),
            stderr: ch.stderr(),
            input_failed: input.is_some(),
        });
    };
    let input_failed = Arc::new(Mutex::new(false));
    // Writing on its own thread: a command that stops reading must not keep us past the deadline (closing the
    // channel makes the write fail).
    let writer_thread = {
        let failed = Arc::clone(&input_failed);
        std::thread::Builder::new()
            .name("tangram-remote-stdin".into())
            .spawn(move || {
                if let Some(data) = input {
                    for chunk in data.chunks(WRITE_CHUNK) {
                        if writer
                            .write_all(chunk)
                            .and_then(|()| writer.flush())
                            .is_err()
                        {
                            *tangram_base::lock(&failed) = true;
                            return;
                        }
                    }
                }
                drop(writer);
            })
    };
    let (tx, rx) = mpsc::channel();
    let reader_thread = std::thread::Builder::new()
        .name("tangram-remote-stdout".into())
        .spawn(move || {
            let mut out = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        // Keep reading past the limit (the channel must be drained), but keep only the start.
                        let room = STDOUT_MAX.saturating_sub(out.len());
                        out.extend_from_slice(&buf[..n.min(room)]);
                    }
                }
            }
            let _ = tx.send(out);
        });
    if writer_thread.is_err() || reader_thread.is_err() {
        ch.close();
        return Err(TimedOut);
    }
    let left = deadline.saturating_duration_since(Instant::now());
    let Ok(stdout) = rx.recv_timeout(left) else {
        ch.close();
        return Err(TimedOut);
    };
    let left = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_secs(1));
    let exit = ch.wait_exit(left);
    if exit.is_none() {
        ch.close();
    }
    let failed = *tangram_base::lock(&input_failed);
    Ok(Output {
        stdout,
        exit,
        stderr: ch.stderr(),
        input_failed: failed,
    })
}
