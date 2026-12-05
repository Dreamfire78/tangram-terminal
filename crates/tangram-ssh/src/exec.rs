//! Exec channels without PTY: a remote command with stdin/stdout as a binary byte stream and stderr kept apart
//! (for diagnostics), e.g. the remote helper.
//!
//! The command runs on an existing connection ([`crate::SshManager::open_exec`]); any number of exec channels
//! and shells share it. [`ExecReader`] (blocking `Read`, stdout) and [`ExecWriter`] (blocking `Write`, stdin)
//! are bounded in both directions, so neither a slow reader nor a slow remote program makes memory grow.
//! [`ExecHandle::close`] ends everything at once: blocked reads return end of input, blocked writes fail.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use russh::ChannelMsg;
use russh::client::Handle;
use tokio::sync::{mpsc, watch};

use crate::connection::ClientHandler;
use crate::error::DisconnectReason;
use crate::manager::{ConnectionKey, Shared, Waker};
use crate::shell::{OpenFailure, ShellExit, ShellStatus, sig_name};

/// Default number of stderr bytes kept (the last ones).
pub const STDERR_LIMIT: usize = 16 * 1024;

/// Chunks of stdout queued for the reader (each at most one SSH packet, ~32 KiB).
const OUTPUT_QUEUE: usize = 64;
/// Chunks of stdin queued for the channel.
const INPUT_QUEUE: usize = 16;
/// Largest chunk one `write` call takes (larger buffers are written partially, as `Write` allows).
const WRITE_CHUNK: usize = 64 * 1024;
/// SSH extended data type of stderr (RFC 4254, `SSH_EXTENDED_DATA_STDERR`).
const EXT_STDERR: u32 = 1;
/// Messages kept while waiting for the exec reply (servers answer before any output; this only bounds memory).
const EARLY_MAX: usize = 64;
/// How long a close waits for EOF/CLOSE to be handed to russh before the status is reported.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// What to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOptions {
    /// The command line, run by the user's login shell on the server (`sh -c` style).
    pub command: String,
    /// Environment variables (servers accept only those listed in `AcceptEnv`; others are silently ignored).
    pub env: Vec<(String, String)>,
    /// Bytes of stderr kept for [`ExecHandle::stderr`] (the last ones).
    pub stderr_limit: usize,
}

impl ExecOptions {
    /// `command` without extra environment, default stderr limit.
    pub fn new(command: impl Into<String>) -> ExecOptions {
        ExecOptions {
            command: command.into(),
            env: Vec::new(),
            stderr_limit: STDERR_LIMIT,
        }
    }
}

/// What the remote command wrote to stderr (the last bytes up to the limit).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stderr {
    /// The kept bytes.
    pub bytes: Vec<u8>,
    /// Bytes dropped at the start because of the limit.
    pub dropped: u64,
}

impl Stderr {
    /// The kept bytes as text (invalid UTF-8 replaced).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

/// New stderr bytes after a position in the whole stream, see [`ExecHandle::wait_stderr`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StderrUpdate {
    /// The bytes after the position that are still kept.
    pub bytes: Vec<u8>,
    /// Bytes after the position that were dropped because of [`ExecOptions::stderr_limit`] (they came before
    /// `bytes`).
    pub lost: u64,
    /// Number of stderr bytes written so far: the position for the next call.
    pub total: u64,
    /// The command has ended: no more stderr will come.
    pub ended: bool,
}

struct ExecState {
    status: ShellStatus,
    stderr: VecDeque<u8>,
    dropped: u64,
}

pub(crate) struct ExecShared {
    state: Mutex<ExecState>,
    changed: Condvar,
    stderr_limit: usize,
    /// Set by `close` (or dropping the handle): the channel task ends everything.
    closing: watch::Sender<bool>,
    waker: Waker,
}

impl ExecShared {
    fn lock(&self) -> MutexGuard<'_, ExecState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, status: ShellStatus) {
        {
            let mut s = self.lock();
            if matches!(s.status, ShellStatus::Exited(_)) {
                return;
            }
            s.status = status;
        }
        self.changed.notify_all();
        (self.waker)();
    }

    fn push_stderr(&self, data: &[u8]) {
        let mut s = self.lock();
        s.stderr.extend(data);
        let over = s.stderr.len().saturating_sub(self.stderr_limit);
        if over > 0 {
            s.stderr.drain(..over);
            s.dropped += over as u64;
        }
        drop(s);
        // Wakes `ExecHandle::wait_stderr` (and harmlessly `wait_exit`, which checks the status again).
        self.changed.notify_all();
    }

    /// See [`ExecHandle::wait_stderr`].
    fn wait_stderr(&self, seen: u64, timeout: Duration) -> StderrUpdate {
        let deadline = Instant::now() + timeout;
        let mut s = self.lock();
        loop {
            let total = s.dropped + s.stderr.len() as u64;
            let ended = matches!(s.status, ShellStatus::Exited(_));
            let left = deadline.saturating_duration_since(Instant::now());
            if total > seen || ended || left.is_zero() {
                let new = total.saturating_sub(seen);
                let kept = new.min(s.stderr.len() as u64) as usize;
                let start = s.stderr.len() - kept;
                return StderrUpdate {
                    bytes: s.stderr.range(start..).copied().collect(),
                    lost: new - kept as u64,
                    total: total.max(seen),
                    ended,
                };
            }
            s = self
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// Pending exec channel, handed to the connection task.
pub(crate) struct ExecRequest {
    opts: ExecOptions,
    shared: Arc<ExecShared>,
    input_rx: mpsc::Receiver<Vec<u8>>,
    data_tx: mpsc::Sender<Vec<u8>>,
}

impl ExecRequest {
    /// Ends the channel before it was opened. Status first, then the queues are dropped: a reader that sees end
    /// of input finds the reason.
    pub(crate) fn fail(self, exit: ShellExit) {
        self.shared.set(ShellStatus::Exited(exit));
    }
}

pub(crate) fn new_exec(
    connection: ConnectionKey,
    opts: ExecOptions,
    shared: &Shared,
) -> (ExecHandle, ExecRequest) {
    let sh = Arc::new(ExecShared {
        state: Mutex::new(ExecState {
            status: ShellStatus::Opening,
            stderr: VecDeque::new(),
            dropped: 0,
        }),
        changed: Condvar::new(),
        stderr_limit: opts.stderr_limit,
        closing: watch::channel(false).0,
        waker: shared.waker.clone(),
    });
    let (input_tx, input_rx) = mpsc::channel(INPUT_QUEUE);
    let (data_tx, data_rx) = mpsc::channel(OUTPUT_QUEUE);
    (
        ExecHandle {
            connection,
            shared: sh.clone(),
            io: Mutex::new(Some((
                ExecReader {
                    rx: data_rx,
                    buf: Vec::new(),
                    pos: 0,
                },
                ExecWriter { tx: input_tx },
            ))),
        },
        ExecRequest {
            opts,
            shared: sh,
            input_rx,
            data_tx,
        },
    )
}

/// A remote command on an exec channel. All methods except [`ExecHandle::wait_exit`] return immediately.
/// Dropping the handle closes the channel (the connection stays open).
pub struct ExecHandle {
    connection: ConnectionKey,
    shared: Arc<ExecShared>,
    io: Mutex<Option<(ExecReader, ExecWriter)>>,
}

impl ExecHandle {
    /// The connection this channel runs on.
    pub fn connection(&self) -> &ConnectionKey {
        &self.connection
    }

    /// Takes stdout (reader) and stdin (writer), once. Use them on dedicated threads, never inside an async
    /// runtime. Dropping the writer sends end of input to the command; the channel stays open for its output.
    pub fn take_io(&self) -> Option<(ExecReader, ExecWriter)> {
        self.io.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Closes the channel at once (end of input and close): blocked reads return `Ok(0)`, writes fail with
    /// `BrokenPipe`. The status becomes the exit status if it already arrived, else [`ShellExit::Closed`].
    pub fn close(&self) {
        self.shared.closing.send_replace(true);
    }

    /// Current status.
    pub fn status(&self) -> ShellStatus {
        self.shared.lock().status.clone()
    }

    /// How the command ended, if it has.
    pub fn exit(&self) -> Option<ShellExit> {
        match self.status() {
            ShellStatus::Exited(e) => Some(e),
            _ => None,
        }
    }

    /// Waits up to `timeout` for the end of the command (blocking; not on the UI thread).
    pub fn wait_exit(&self, timeout: Duration) -> Option<ShellExit> {
        let deadline = Instant::now() + timeout;
        let mut s = self.shared.lock();
        loop {
            if let ShellStatus::Exited(e) = &s.status {
                return Some(e.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            s = self
                .shared
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Waits up to `timeout` for stderr bytes after position `seen` (the number of stderr bytes already handled;
    /// start with 0, then pass [`StderrUpdate::total`]) or for the end of the command, whichever comes first.
    /// Returns at once if there are such bytes already. An event source for stderr without polling; blocking,
    /// not on the UI thread.
    pub fn wait_stderr(&self, seen: u64, timeout: Duration) -> StderrUpdate {
        self.shared.wait_stderr(seen, timeout)
    }

    /// What the command wrote to stderr so far (the last [`ExecOptions::stderr_limit`] bytes).
    pub fn stderr(&self) -> Stderr {
        let s = self.shared.lock();
        Stderr {
            bytes: s.stderr.iter().copied().collect(),
            dropped: s.dropped,
        }
    }
}

impl Drop for ExecHandle {
    fn drop(&mut self) {
        self.close();
    }
}

/// stdout of the command as a blocking [`Read`]. `Ok(0)` once the channel has ended (or was closed); then
/// [`ExecHandle::exit`] says why. Must not be used from inside an async runtime.
pub struct ExecReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for ExecReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.buf.len() {
            match self.rx.blocking_recv() {
                Some(v) => {
                    self.buf = v;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// stdin of the command as a blocking [`Write`]; blocks while the queue to the channel is full. Fails with
/// `BrokenPipe` once the channel has ended. Dropping it sends end of input. Must not be used from inside an
/// async runtime.
pub struct ExecWriter {
    tx: mpsc::Sender<Vec<u8>>,
}

impl Write for ExecWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(WRITE_CHUNK);
        self.tx
            .blocking_send(buf[..n].to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "exec channel closed"))?;
        Ok(n)
    }

    /// Data is queued in order; there is nothing to flush beyond the queue (like a pipe).
    fn flush(&mut self) -> io::Result<()> {
        if self.tx.is_closed() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "exec channel closed",
            ));
        }
        Ok(())
    }
}

/// Resolves once the flag is set; never if its sender is dropped unset (e.g. the writer ended because the
/// channel is gone: the read loop then still collects the exit status). Holds no borrow across awaits.
async fn until_set(rx: &mut watch::Receiver<bool>) {
    if rx.wait_for(|c| *c).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Opens the channel, runs the command and pumps data until it closes.
pub(crate) async fn run_exec(
    handle: Arc<Handle<ClientHandler>>,
    req: ExecRequest,
    mut conn_reason: watch::Receiver<Option<DisconnectReason>>,
) {
    let ExecRequest {
        opts,
        shared,
        input_rx,
        data_tx,
    } = req;
    let exit = pump(&handle, &opts, &shared, input_rx, &data_tx).await;
    let exit = match exit {
        Some(e) => e,
        None => {
            // Channel gone without status: if the connection is dying, report why.
            if conn_reason.borrow().is_none() {
                let _ =
                    tokio::time::timeout(Duration::from_millis(500), conn_reason.changed()).await;
            }
            match conn_reason.borrow().clone() {
                Some(r) => ShellExit::Disconnected(r),
                None => ShellExit::Closed,
            }
        }
    };
    // Status (and stderr) before the end of stdout: a reader that sees end of input finds both.
    shared.set(ShellStatus::Exited(exit));
    drop(data_tx);
}

async fn pump(
    handle: &Handle<ClientHandler>,
    opts: &ExecOptions,
    shared: &ExecShared,
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    data_tx: &mpsc::Sender<Vec<u8>>,
) -> Option<ShellExit> {
    let mut closing = shared.closing.subscribe();
    let opened = tokio::select! {
        c = handle.channel_open_session() => c,
        _ = until_set(&mut closing) => return Some(ShellExit::Closed),
    };
    let mut channel = match opened {
        Ok(c) => c,
        Err(russh::Error::ChannelOpenFailure(f)) => {
            return Some(ShellExit::OpenFailed(OpenFailure::ChannelRefused(format!(
                "{f:?}"
            ))));
        }
        Err(_) => return None,
    };
    for (k, v) in &opts.env {
        let _ = channel.set_env(false, k.as_str(), v.as_str()).await;
    }
    let started = tokio::select! {
        r = channel.exec(true, opts.command.as_bytes()) => r,
        _ = until_set(&mut closing) => {
            let _ = channel.close().await;
            return Some(ShellExit::Closed);
        }
    };
    if started.is_err() {
        return None;
    }
    // Wait for the server's answer to the exec request before any input goes out. Sending stdin before the reply
    // while other channels of the session were being opened wedged the russh session in tests;
    // waiting costs one round trip and matches what the command sees anyway (input is queued meanwhile).
    let mut early: Vec<ChannelMsg> = Vec::new();
    loop {
        let msg = tokio::select! {
            m = channel.wait() => m,
            _ = until_set(&mut closing) => {
                let _ = channel.close().await;
                return Some(ShellExit::Closed);
            }
        };
        match msg {
            None => return None,
            Some(ChannelMsg::Success) => break,
            Some(ChannelMsg::Failure) => {
                return Some(ShellExit::OpenFailed(OpenFailure::CommandRefused));
            }
            Some(ChannelMsg::Close) => {
                early.push(ChannelMsg::Close);
                break;
            }
            Some(m) => {
                // Output or status before the reply (unusual): handled below, in order.
                early.push(m);
                if early.len() >= EARLY_MAX {
                    break;
                }
            }
        }
    }
    shared.set(ShellStatus::Running);
    let (mut read, write) = channel.split();

    // Writer: stdin and close, independent of the output. The read loop stops on our own close at once: russh
    // forgets a channel once we close it (the server's CLOSE reply is dropped), and a stalled reader must not
    // keep the channel's read half alive (russh blocks its whole session task while a channel's buffer is full).
    let mut user_close = shared.closing.subscribe();
    let writer = tokio::spawn(async move {
        let mut input_open = true;
        loop {
            tokio::select! {
                d = input_rx.recv(), if input_open => match d {
                    Some(d) => {
                        let sent = tokio::select! {
                            r = write.data_bytes(d) => r.is_ok(),
                            _ = until_set(&mut user_close) => break,
                        };
                        if !sent {
                            // Channel or connection gone; the read loop reports why.
                            return;
                        }
                    }
                    None => {
                        // All writers dropped: end of input, keep reading the output.
                        input_open = false;
                        let _ = write.eof().await;
                    }
                },
                _ = until_set(&mut user_close) => break,
            }
        }
        // Dropping the input queue first: blocked writers fail at once.
        drop(input_rx);
        let _ = write.eof().await;
        let _ = write.close().await;
    });

    let mut exit: Option<ShellExit> = None;
    let mut early = early.into_iter();
    loop {
        let msg = match early.next() {
            Some(m) => Some(m),
            None => tokio::select! {
                m = read.wait() => m,
                _ = until_set(&mut closing) => break,
            },
        };
        let Some(msg) = msg else {
            break;
        };
        match msg {
            ChannelMsg::Data { data } => {
                // A dropped reader is fine (output discarded); a stalled one must not block closing.
                tokio::select! {
                    _ = data_tx.send(data.to_vec()) => {}
                    _ = until_set(&mut closing) => break,
                }
            }
            ChannelMsg::ExtendedData { data, ext } => {
                if ext == EXT_STDERR {
                    shared.push_stderr(&data);
                }
            }
            ChannelMsg::ExitStatus { exit_status } => {
                exit = Some(ShellExit::Code(exit_status));
            }
            ChannelMsg::ExitSignal {
                signal_name,
                core_dumped,
                error_message,
                ..
            } => {
                exit = Some(ShellExit::Signal {
                    name: sig_name(&signal_name),
                    core_dumped,
                    message: error_message,
                });
            }
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    // Free russh's buffer of this channel first (unblocks its session task if this channel stalled it).
    drop(read);
    let closed_by_us = *shared.closing.borrow();
    if closed_by_us {
        // The writer sends EOF/CLOSE. It is never aborted here: without CLOSE the server would keep the channel
        // (and keep sending, russh grants window on receipt). If russh is slow to take the messages, the status
        // is reported anyway after a while and the writer finishes in the background.
        let _ = tokio::time::timeout(CLOSE_WAIT, writer).await;
    } else {
        // The server closed the channel: stop the writer (blocked writers fail once it is gone).
        writer.abort();
    }
    match exit {
        Some(e) => Some(e),
        None if closed_by_us => Some(ShellExit::Closed),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn shared(limit: usize) -> ExecShared {
        ExecShared {
            state: Mutex::new(ExecState {
                status: ShellStatus::Opening,
                stderr: VecDeque::new(),
                dropped: 0,
            }),
            changed: Condvar::new(),
            stderr_limit: limit,
            closing: watch::channel(false).0,
            waker: Arc::new(|| {}),
        }
    }

    #[test]
    fn stderr_keeps_the_last_bytes() {
        let s = shared(5);
        s.push_stderr(b"abc");
        s.push_stderr(b"defgh");
        let st = s.lock();
        assert_eq!(st.stderr.iter().copied().collect::<Vec<_>>(), b"defgh");
        assert_eq!(st.dropped, 3);
    }

    #[test]
    fn wait_stderr_returns_new_bytes_and_the_end() {
        let s = Arc::new(shared(5));
        // Nothing yet: times out with nothing new.
        let u = s.wait_stderr(0, Duration::from_millis(10));
        assert_eq!((u.bytes.as_slice(), u.total, u.ended), (&b""[..], 0, false));
        s.push_stderr(b"abc");
        let u = s.wait_stderr(0, Duration::from_secs(5));
        assert_eq!((u.bytes.as_slice(), u.lost, u.total), (&b"abc"[..], 0, 3));
        // Bytes pushed from another thread wake a waiter.
        let s2 = Arc::clone(&s);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            s2.push_stderr(b"defgh");
        });
        let u = s.wait_stderr(3, Duration::from_secs(5));
        t.join().unwrap();
        assert_eq!((u.bytes.as_slice(), u.lost, u.total), (&b"defgh"[..], 0, 8));
        // Over the limit: what was dropped after the position is reported as lost.
        s.push_stderr(b"ijklmn");
        let u = s.wait_stderr(8, Duration::from_secs(5));
        assert_eq!(
            (u.bytes.as_slice(), u.lost, u.total),
            (&b"jklmn"[..], 1, 14)
        );
        // The end wakes a waiter too.
        let s2 = Arc::clone(&s);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            s2.set(ShellStatus::Exited(ShellExit::Code(0)));
        });
        let u = s.wait_stderr(14, Duration::from_secs(5));
        t.join().unwrap();
        assert!(u.ended && u.bytes.is_empty() && u.total == 14);
    }

    #[test]
    fn exited_status_is_final() {
        let s = shared(5);
        s.set(ShellStatus::Exited(ShellExit::Code(3)));
        s.set(ShellStatus::Running);
        assert_eq!(s.lock().status, ShellStatus::Exited(ShellExit::Code(3)));
    }
}
