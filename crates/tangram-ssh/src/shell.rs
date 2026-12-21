//! Shell channels: a session channel with PTY, running the login shell or a command.

use std::io::{self, Read};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use russh::client::Handle;
use russh::{ChannelMsg, Sig};
use tokio::sync::{mpsc, watch};

use crate::connection::ClientHandler;
use crate::error::DisconnectReason;
use crate::manager::{ConnectionKey, Shared, Waker};

/// Terminal size in cells and pixels (pixels may be 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtySize {
    /// Rows.
    pub rows: u16,
    /// Columns.
    pub cols: u16,
    /// Width in pixels (0 = unknown).
    pub pixel_width: u16,
    /// Height in pixels (0 = unknown).
    pub pixel_height: u16,
}

impl PtySize {
    /// Size in cells, pixels unknown.
    pub fn cells(rows: u16, cols: u16) -> PtySize {
        PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

/// What to start on the channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellOptions {
    /// Initial size.
    pub size: PtySize,
    /// `TERM` value, default `xterm-256color`.
    pub term: String,
    /// Environment variables (servers accept only those listed in `AcceptEnv`; others are
    /// silently ignored).
    pub env: Vec<(String, String)>,
    /// `None`: login shell; `Some(cmd)`: run `cmd` (exec request) instead.
    pub command: Option<String>,
}

impl ShellOptions {
    /// Login shell with `xterm-256color` and the given size.
    pub fn new(size: PtySize) -> ShellOptions {
        ShellOptions {
            size,
            term: "xterm-256color".into(),
            env: Vec::new(),
            command: None,
        }
    }
}

/// How a shell ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellExit {
    /// Exit code of the remote program.
    Code(u32),
    /// The remote program was killed by a signal.
    Signal {
        /// Signal name without `SIG`, e.g. `TERM`.
        name: String,
        /// Whether a core dump was written.
        core_dumped: bool,
        /// Message of the server (may be empty).
        message: String,
    },
    /// The channel was closed without exit status (e.g. after [`ShellHandle::close`]).
    Closed,
    /// The connection ended (or could not be established).
    Disconnected(DisconnectReason),
    /// The server refused the channel, PTY or shell.
    OpenFailed(OpenFailure),
}

/// Why a shell or command could not be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenFailure {
    /// There is no established connection.
    NoConnection,
    /// The server refused the channel (reason from the library, shown as it is).
    ChannelRefused(String),
    /// The server refused to start the shell.
    ShellRefused,
    /// The server refused to start the command.
    CommandRefused,
}

impl std::fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenFailure::NoConnection => f.write_str("no established connection"),
            OpenFailure::ChannelRefused(r) => write!(f, "the server refused the channel ({r})"),
            OpenFailure::ShellRefused => f.write_str("the server refused to start the shell"),
            OpenFailure::CommandRefused => f.write_str("the server refused to start the command"),
        }
    }
}

impl std::fmt::Display for ShellExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShellExit::Code(c) => write!(f, "Process ended, code {c}"),
            ShellExit::Signal { name, .. } => write!(f, "Process ended by signal {name}"),
            ShellExit::Closed => f.write_str("Session ended"),
            ShellExit::Disconnected(r) => write!(f, "Disconnected: {r}"),
            ShellExit::OpenFailed(m) => write!(f, "The shell could not be started: {m}"),
        }
    }
}

/// State of a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellStatus {
    /// Waiting for the connection or the channel.
    Opening,
    /// Running.
    Running,
    /// Ended.
    Exited(ShellExit),
}

pub(crate) struct ShellShared {
    status: Mutex<ShellStatus>,
    waker: Waker,
}

impl ShellShared {
    fn lock(&self) -> MutexGuard<'_, ShellStatus> {
        tangram_base::lock(&self.status)
    }

    fn set(&self, status: ShellStatus) {
        {
            let mut s = self.lock();
            if matches!(*s, ShellStatus::Exited(_)) {
                return;
            }
            *s = status;
        }
        (self.waker)();
    }
}

pub(crate) enum ShellCmd {
    Write(Vec<u8>),
    Resize(PtySize),
    Close,
}

/// Bounded queue of output chunks between the channel and the reader (back-pressure to the
/// SSH flow control when the reader is slow).
const OUTPUT_QUEUE: usize = 64;

/// Pending shell, handed to the connection task.
pub(crate) struct ShellRequest {
    opts: ShellOptions,
    shared: Arc<ShellShared>,
    cmd_rx: mpsc::UnboundedReceiver<ShellCmd>,
    data_tx: mpsc::Sender<Vec<u8>>,
}

impl ShellRequest {
    /// Ends the shell before it was opened.
    pub(crate) fn fail(self, reason: DisconnectReason) {
        // Status first, then the data sender is dropped: a reader that sees EOF finds the reason.
        self.shared
            .set(ShellStatus::Exited(ShellExit::Disconnected(reason)));
    }
}

pub(crate) fn new_shell(
    connection: ConnectionKey,
    opts: ShellOptions,
    shared: &Shared,
) -> (ShellHandle, ShellRequest) {
    let sh = Arc::new(ShellShared {
        status: Mutex::new(ShellStatus::Opening),
        waker: shared.waker.clone(),
    });
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (data_tx, data_rx) = mpsc::channel(OUTPUT_QUEUE);
    // Weak: the reader must still see the end of the output when the channel task drops
    // its sender.
    let inject_tx = data_tx.downgrade();
    (
        ShellHandle {
            inject_tx,
            connection,
            shared: sh.clone(),
            cmd_tx,
            reader: Mutex::new(Some(ShellReader {
                rx: data_rx,
                buf: Vec::new(),
                pos: 0,
            })),
        },
        ShellRequest {
            opts,
            shared: sh,
            cmd_rx,
            data_tx,
        },
    )
}

/// A shell on an SSH connection. All methods return immediately. Dropping the handle closes the
/// channel (the connection stays open for other shells).
pub struct ShellHandle {
    inject_tx: mpsc::WeakSender<Vec<u8>>,
    connection: ConnectionKey,
    shared: Arc<ShellShared>,
    cmd_tx: mpsc::UnboundedSender<ShellCmd>,
    reader: Mutex<Option<ShellReader>>,
}

impl ShellHandle {
    /// The connection this shell runs on.
    pub fn connection(&self) -> &ConnectionKey {
        &self.connection
    }

    /// Takes the output reader (once). Read it on a dedicated thread.
    pub fn take_reader(&self) -> Option<ShellReader> {
        tangram_base::lock(&self.reader).take()
    }

    /// Puts text of our own (e.g. a login banner) into the output stream. Dropped when the
    /// output queue is full or has ended.
    pub fn inject_output(&self, data: Vec<u8>) {
        if let Some(tx) = self.inject_tx.upgrade() {
            let _ = tx.try_send(data);
        }
    }

    /// Sends input. Queued while the shell is still opening. `false` if the shell has ended.
    pub fn write(&self, data: &[u8]) -> bool {
        !self.is_ended() && self.cmd_tx.send(ShellCmd::Write(data.to_vec())).is_ok()
    }

    /// Changes the terminal size.
    pub fn resize(&self, size: PtySize) {
        let _ = self.cmd_tx.send(ShellCmd::Resize(size));
    }

    /// Closes the channel (sends EOF and close). The shell ends with [`ShellExit::Closed`] or the
    /// exit status the server still sends.
    pub fn close(&self) {
        let _ = self.cmd_tx.send(ShellCmd::Close);
    }

    /// Current status.
    pub fn status(&self) -> ShellStatus {
        self.shared.lock().clone()
    }

    /// How the shell ended, if it has.
    pub fn exit(&self) -> Option<ShellExit> {
        match self.status() {
            ShellStatus::Exited(e) => Some(e),
            _ => None,
        }
    }

    fn is_ended(&self) -> bool {
        matches!(*self.shared.lock(), ShellStatus::Exited(_))
    }
}

impl Drop for ShellHandle {
    fn drop(&mut self) {
        self.close();
    }
}

/// Output of a shell as a blocking [`Read`]. Returns `Ok(0)` when the shell has ended; then
/// [`ShellHandle::exit`] says why. Must not be used from inside an async runtime.
pub struct ShellReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl ShellReader {
    /// Next chunk without blocking: `Ok(Some)` data, `Ok(None)` nothing yet, `Err(())` ended.
    #[allow(clippy::result_unit_err)]
    pub fn try_next(&mut self) -> Result<Option<Vec<u8>>, ()> {
        if self.pos < self.buf.len() {
            let rest = self.buf.split_off(self.pos);
            self.buf.clear();
            self.pos = 0;
            return Ok(Some(rest));
        }
        match self.rx.try_recv() {
            Ok(v) => Ok(Some(v)),
            Err(mpsc::error::TryRecvError::Empty) => Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => Err(()),
        }
    }
}

impl Read for ShellReader {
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

pub(crate) fn sig_name(sig: &Sig) -> String {
    match sig {
        Sig::ABRT => "ABRT".into(),
        Sig::ALRM => "ALRM".into(),
        Sig::FPE => "FPE".into(),
        Sig::HUP => "HUP".into(),
        Sig::ILL => "ILL".into(),
        Sig::INT => "INT".into(),
        Sig::KILL => "KILL".into(),
        Sig::PIPE => "PIPE".into(),
        Sig::QUIT => "QUIT".into(),
        Sig::SEGV => "SEGV".into(),
        Sig::TERM => "TERM".into(),
        Sig::USR1 => "USR1".into(),
        Sig::Custom(s) => s.clone(),
    }
}

/// Opens the channel and pumps data until it closes.
pub(crate) async fn run_shell(
    handle: Arc<Handle<ClientHandler>>,
    req: ShellRequest,
    mut conn_reason: watch::Receiver<Option<DisconnectReason>>,
) {
    let ShellRequest {
        opts,
        shared,
        mut cmd_rx,
        data_tx,
    } = req;
    let exit = pump(&handle, &opts, &shared, &mut cmd_rx, &data_tx).await;
    let exit = exit_or_disconnect(exit, &mut conn_reason).await;
    shared.set(ShellStatus::Exited(exit));
    drop(data_tx);
}

/// How long a channel that ended without a status waits for the connection's reason to end.
const REASON_WAIT: Duration = Duration::from_millis(500);

/// The exit of a channel (shell or exec) that ended: `exit` if known; otherwise the channel is gone without
/// status, and if the connection is dying (reason set now or within [`REASON_WAIT`]) the exit says why.
pub(crate) async fn exit_or_disconnect(
    exit: Option<ShellExit>,
    conn_reason: &mut watch::Receiver<Option<DisconnectReason>>,
) -> ShellExit {
    if let Some(e) = exit {
        return e;
    }
    if conn_reason.borrow().is_none() {
        let _ = tokio::time::timeout(REASON_WAIT, conn_reason.changed()).await;
    }
    match conn_reason.borrow().clone() {
        Some(r) => ShellExit::Disconnected(r),
        None => ShellExit::Closed,
    }
}

async fn pump(
    handle: &Handle<ClientHandler>,
    opts: &ShellOptions,
    shared: &ShellShared,
    cmd_rx: &mut mpsc::UnboundedReceiver<ShellCmd>,
    data_tx: &mpsc::Sender<Vec<u8>>,
) -> Option<ShellExit> {
    let channel = match handle.channel_open_session().await {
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
    let s = opts.size;
    if channel
        .request_pty(
            false,
            &opts.term,
            u32::from(s.cols),
            u32::from(s.rows),
            u32::from(s.pixel_width),
            u32::from(s.pixel_height),
            &[],
        )
        .await
        .is_err()
    {
        return None;
    }
    let started = match &opts.command {
        Some(cmd) => channel.exec(true, cmd.as_bytes()).await,
        None => channel.request_shell(true).await,
    };
    if started.is_err() {
        return None;
    }
    let (mut read, write) = channel.split();

    // Writer: input, resize and close run independently of the output, so a slow reader never
    // blocks typing and vice versa.
    let (closing_tx, mut closing_rx) = watch::channel(false);
    // The receiver moves into the writer task; the caller keeps an empty one (so commands sent after an early
    // failure, before the status is set, are still accepted and dropped).
    let mut writer_rx = std::mem::replace(cmd_rx, mpsc::unbounded_channel().1);
    let writer = tokio::spawn(async move {
        while let Some(cmd) = writer_rx.recv().await {
            match cmd {
                ShellCmd::Write(d) => {
                    if write.data_bytes(d).await.is_err() {
                        // Channel or connection gone; the reader reports why.
                        return;
                    }
                }
                ShellCmd::Resize(s) => {
                    let _ = write
                        .window_change(
                            u32::from(s.cols),
                            u32::from(s.rows),
                            u32::from(s.pixel_width),
                            u32::from(s.pixel_height),
                        )
                        .await;
                }
                ShellCmd::Close => break,
            }
        }
        // Explicit close or handle dropped.
        let _ = write.eof().await;
        let _ = write.close().await;
        let _ = closing_tx.send(true);
    });

    let mut exit: Option<ShellExit> = None;
    let mut awaiting_start_reply = true;
    loop {
        let msg = tokio::select! {
            m = read.wait() => m,
            // russh forgets a channel as soon as we close it and drops the server's CLOSE
            // reply, so `wait` would never end: stop here.
            _ = closing_rx.wait_for(|c| *c) => break,
        };
        let Some(msg) = msg else {
            break;
        };
        match msg {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                if awaiting_start_reply {
                    awaiting_start_reply = false;
                    shared.set(ShellStatus::Running);
                }
                // A dropped reader is fine: output is discarded.
                let _ = data_tx.send(data.to_vec()).await;
            }
            ChannelMsg::Success => {
                if awaiting_start_reply {
                    awaiting_start_reply = false;
                    shared.set(ShellStatus::Running);
                }
            }
            ChannelMsg::Failure if awaiting_start_reply => {
                exit = Some(ShellExit::OpenFailed(OpenFailure::ShellRefused));
                break;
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
    writer.abort();
    let closed_by_us = *closing_rx.borrow_and_update();
    match exit {
        Some(e) => Some(e),
        None if closed_by_us => Some(ShellExit::Closed),
        None => None,
    }
}

/// Upper limit of a displayed login banner.
const BANNER_MAX: usize = 16 * 1024;

/// Makes the banner text of a server safe to print into a terminal: keeps printable text and
/// tabs, turns `\r\n` and a lone `\r` into `\n`, and removes every other control character
/// (C0, DEL and C1), so the server cannot inject escape sequences.
pub fn sanitize_banner(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(BANNER_MAX));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if out.len() >= BANNER_MAX {
            break;
        }
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod banner_tests {
    use super::sanitize_banner;

    #[test]
    fn keeps_text_newlines_and_tabs() {
        assert_eq!(
            sanitize_banner("Hallo\tWelt\r\nzwei\rdrei\n"),
            "Hallo\tWelt\nzwei\ndrei\n"
        );
        assert_eq!(sanitize_banner("Grüße ✓"), "Grüße ✓");
    }

    #[test]
    fn strips_escape_sequences_and_controls() {
        let evil = "a\x1b[2Jb\x1b]0;title\x07c\u{9b}31md\x00e\x7ff\x08g";
        let out = sanitize_banner(evil);
        assert!(!out.chars().any(|c| c.is_control()), "{out:?}");
        assert!(!out.contains('\x1b') && !out.contains('\u{9b}'));
    }

    #[test]
    fn is_limited() {
        assert!(sanitize_banner(&"x".repeat(100_000)).len() <= 16 * 1024);
    }
}

#[cfg(test)]
mod exit_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn known_exit_wins() {
        let (tx, mut rx) = watch::channel(Some(DisconnectReason::ByUser));
        let exit = run(exit_or_disconnect(Some(ShellExit::Code(3)), &mut rx));
        assert_eq!(exit, ShellExit::Code(3));
        drop(tx);
    }

    #[test]
    fn missing_exit_reports_the_connection_reason() {
        let (tx, mut rx) = watch::channel(Some(DisconnectReason::Cancelled));
        let exit = run(exit_or_disconnect(None, &mut rx));
        assert_eq!(exit, ShellExit::Disconnected(DisconnectReason::Cancelled));
        drop(tx);
    }

    #[test]
    fn missing_exit_waits_for_a_late_reason() {
        let (tx, mut rx) = watch::channel(None);
        let exit = run(async {
            let late = async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let _ = tx.send(Some(DisconnectReason::ByUser));
                std::future::pending::<()>().await;
            };
            tokio::select! {
                e = exit_or_disconnect(None, &mut rx) => e,
                () = late => unreachable!(),
            }
        });
        assert_eq!(exit, ShellExit::Disconnected(DisconnectReason::ByUser));
    }

    #[test]
    fn missing_exit_without_reason_is_closed() {
        let (tx, mut rx) = watch::channel::<Option<DisconnectReason>>(None);
        drop(tx);
        let exit = run(exit_or_disconnect(None, &mut rx));
        assert_eq!(exit, ShellExit::Closed);
    }
}
