//! Data sources of a terminal session: [`Backend`] (one running session: a program in a
//! pseudo-terminal, a shell channel over SSH, ...) and [`Starter`] (starts a new one, for the
//! first start and for [`crate::Terminal::restart`]).
//!
//! * [`PtyBackend`] / [`PtyStarter`]: a local program in a pseudo-terminal ([`tangram_pty`]).
//! * [`ChannelReader`]: a blocking [`Read`] over a channel of byte chunks, for backends whose
//!   output arrives as messages (e.g. an SSH channel running on an async runtime).
//! * `TestBackend`: an in-memory backend for tests (feed output, inspect what was written).

use std::io::{self, Read};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
#[cfg(any(test, feature = "test-support"))]
use std::sync::mpsc::{self, Sender};
#[cfg(any(test, feature = "test-support"))]
use std::sync::{Condvar, Mutex};
use std::time::Duration;
#[cfg(any(test, feature = "test-support"))]
use std::time::Instant;

use tangram_pty::{CommandSpec, Pty};

#[cfg(any(test, feature = "test-support"))]
use crate::lock;
use crate::replay::Replay;
use crate::terminal::{ExitStatus, TermError, TermSize};

/// One running session of a data source: where a [`crate::Terminal`] gets the program's output
/// from and where it sends input to.
///
/// The terminal calls these methods from its worker threads (reader, writer, parser) and from
/// the UI thread (`resize`, `kill`), so they must not block for long, except
/// [`Backend::wait_end`] and the reader returned by [`Backend::take_reader`].
pub trait Backend: Send + Sync {
    /// The program's output, taken once when the session starts. `read` blocks until output
    /// arrives and returns `Ok(0)` (or an error) when the output has ended (program ended,
    /// connection lost).
    fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError>;

    /// Sends input (keystrokes, pasted text, answers to terminal queries). Called on the
    /// terminal's writer thread, so it may block while the data is delivered. An error ends
    /// the writer (no further input is sent).
    fn write(&self, data: &[u8]) -> io::Result<()>;

    /// The terminal size changed (cells; pixel sizes as in [`TermSize`]). Errors are ignored
    /// (e.g. the session already ended).
    fn resize(&self, size: TermSize) -> io::Result<()>;

    /// How the session ended. Called by the parser thread once the reader reported the end of
    /// the output; may wait up to `timeout` (an exit code can arrive slightly after the
    /// output ended). `None` if unknown, shown as "[Prozess beendet]".
    fn wait_end(&self, timeout: Duration) -> Option<ExitStatus>;

    /// Ends the session (kills the program, closes the channel). The reader must then
    /// report the end of the output. Not an error if it already ended.
    fn kill(&self);

    /// Process id of a local program, if any.
    fn process_id(&self) -> Option<u32> {
        None
    }

    /// Says which parts of the output are old output played again; the terminal shows them but does not answer
    /// the queries in them. `None`: the source never replays anything.
    fn replay(&self) -> Option<Arc<Replay>> {
        None
    }

    /// Whether the other side repaints its screen with absolute cursor positions after a resize
    /// and assumes it owns all rows above the cursor (ConPTY on Windows). The terminal then
    /// never pulls scrollback lines into the screen on a resize (they would be overwritten) and
    /// moves the old content into the scrollback before a restart (so a new session starts on
    /// an empty screen). `false` for xterm-like data sources (a Unix PTY, SSH channels, also on
    /// Windows).
    fn redraws_with_absolute_positions(&self) -> bool {
        false
    }
}

/// Starts new sessions of a data source: the first one when the terminal is created
/// ([`crate::Terminal::with_backend`]) and a fresh one on [`crate::Terminal::restart`] (local: a
/// new process, SSH: a new channel).
///
/// Closures `FnMut(TermSize) -> Result<Arc<dyn Backend>, TermError>` are starters too.
pub trait Starter: Send + Sync {
    /// Starts a new session of `size`. Should not block for long (it runs on the UI thread): a
    /// data source that needs time to connect returns a backend right away whose reader
    /// delivers the output once connected.
    fn start(&mut self, size: TermSize) -> Result<Arc<dyn Backend>, TermError>;

    /// The local command this starter runs, if it runs one ([`crate::Terminal::command`]).
    fn command(&self) -> Option<&CommandSpec> {
        None
    }
}

impl<F> Starter for F
where
    F: FnMut(TermSize) -> Result<Arc<dyn Backend>, TermError> + Send + Sync,
{
    fn start(&mut self, size: TermSize) -> Result<Arc<dyn Backend>, TermError> {
        self(size)
    }
}

// ----- local pseudo-terminal ----------------------------------------------------------------

/// A local program in a pseudo-terminal (ConPTY on Windows).
pub struct PtyBackend {
    pty: Pty,
}

impl PtyBackend {
    /// Starts `command` in a new pseudo-terminal of `size`.
    pub fn spawn(command: &CommandSpec, size: TermSize) -> Result<Self, TermError> {
        let pty = tangram_pty::spawn(command, size.pty()).map_err(TermError::Spawn)?;
        Ok(Self { pty })
    }
}

impl Backend for PtyBackend {
    fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError> {
        self.pty.take_reader().map_err(TermError::Spawn)
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        self.pty.write(data).map_err(io::Error::other)
    }

    fn resize(&self, size: TermSize) -> io::Result<()> {
        self.pty.resize(size.pty()).map_err(io::Error::other)
    }

    fn wait_end(&self, timeout: Duration) -> Option<ExitStatus> {
        // `u32::MAX`: the status could not be determined.
        self.pty
            .wait_timeout(timeout)
            .map(|c| ExitStatus::exited((c != u32::MAX).then_some(c as i32)))
    }

    fn kill(&self) {
        // Ends the program; the reader then sees EOF.
        let _ = self.pty.kill();
    }

    fn process_id(&self) -> Option<u32> {
        self.pty.process_id()
    }

    fn redraws_with_absolute_positions(&self) -> bool {
        // ConPTY keeps no scrollback, grows at the bottom and repaints with absolute positions.
        cfg!(windows)
    }
}

/// Starts a local command in a pseudo-terminal ([`PtyBackend`]); [`crate::Terminal::spawn`] uses
/// it.
#[derive(Debug, Clone)]
pub struct PtyStarter {
    command: CommandSpec,
}

impl PtyStarter {
    /// A starter for `command`.
    pub fn new(command: CommandSpec) -> Self {
        Self { command }
    }
}

impl Starter for PtyStarter {
    fn start(&mut self, size: TermSize) -> Result<Arc<dyn Backend>, TermError> {
        Ok(Arc::new(PtyBackend::spawn(&self.command, size)?))
    }

    fn command(&self) -> Option<&CommandSpec> {
        Some(&self.command)
    }
}

// ----- channel reader -----------------------------------------------------------------------

/// A blocking [`Read`] over a channel of byte chunks: `read` waits for the next chunk and
/// returns `Ok(0)` once all senders are gone. Lets a backend whose output arrives as messages
/// (e.g. from an async task) hand out a reader ([`Backend::take_reader`]).
pub struct ChannelReader {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl ChannelReader {
    /// A reader over `rx`.
    pub fn new(rx: Receiver<Vec<u8>>) -> Self {
        Self {
            rx,
            pending: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.pending.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.pending = chunk;
                    self.pos = 0;
                }
                // All senders gone: end of the output.
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// ----- test backend -------------------------------------------------------------------------

/// An in-memory backend for tests: output is fed with [`TestBackend::output`], what the
/// terminal writes is collected ([`TestBackend::take_written`]), resizes are recorded and the
/// session ends with [`TestBackend::end`] (or [`Backend::kill`]).
#[cfg(any(test, feature = "test-support"))]
pub struct TestBackend {
    absolute: bool,
    output: Mutex<Option<Sender<Vec<u8>>>>,
    reader: Mutex<Option<ChannelReader>>,
    written: Mutex<Vec<u8>>,
    sizes: Mutex<Vec<TermSize>>,
    end: Mutex<Option<ExitStatus>>,
    ended: Condvar,
    killed: Mutex<bool>,
}

#[cfg(any(test, feature = "test-support"))]
impl TestBackend {
    /// A running session; `redraws_with_absolute_positions` answers `absolute`.
    pub fn new(absolute: bool) -> Arc<Self> {
        let (tx, rx) = mpsc::channel();
        Arc::new(Self {
            absolute,
            output: Mutex::new(Some(tx)),
            reader: Mutex::new(Some(ChannelReader::new(rx))),
            written: Mutex::new(Vec::new()),
            sizes: Mutex::new(Vec::new()),
            end: Mutex::new(None),
            ended: Condvar::new(),
            killed: Mutex::new(false),
        })
    }

    /// Program output (ignored after the end).
    pub fn output(&self, bytes: &[u8]) {
        if let Some(tx) = lock(&self.output).as_ref() {
            let _ = tx.send(bytes.to_vec());
        }
    }

    /// Ends the session with `status` (after the output fed so far).
    pub fn end(&self, status: ExitStatus) {
        let mut end = lock(&self.end);
        if end.is_none() {
            *end = Some(status);
        }
        self.ended.notify_all();
        drop(end);
        lock(&self.output).take();
    }

    /// Everything written so far, since the last call.
    pub fn take_written(&self) -> Vec<u8> {
        std::mem::take(&mut *lock(&self.written))
    }

    /// Sizes passed to [`Backend::resize`], oldest first.
    pub fn sizes(&self) -> Vec<TermSize> {
        lock(&self.sizes).clone()
    }

    /// Whether [`Backend::kill`] was called.
    pub fn killed(&self) -> bool {
        *lock(&self.killed)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Backend for TestBackend {
    fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError> {
        match lock(&self.reader).take() {
            Some(r) => Ok(Box::new(r)),
            None => Err(TermError::Start("output reader already taken".into())),
        }
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        if lock(&self.end).is_some() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "session ended"));
        }
        lock(&self.written).extend_from_slice(data);
        Ok(())
    }

    fn resize(&self, size: TermSize) -> io::Result<()> {
        lock(&self.sizes).push(size);
        Ok(())
    }

    fn wait_end(&self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        let mut end = lock(&self.end);
        loop {
            if end.is_some() {
                return end.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            end = self
                .ended
                .wait_timeout(end, left)
                .map(|(g, _)| g)
                .unwrap_or_else(|e| e.into_inner().0);
        }
    }

    fn kill(&self) {
        *lock(&self.killed) = true;
        self.end(ExitStatus::exited(None));
    }

    fn redraws_with_absolute_positions(&self) -> bool {
        self.absolute
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_reader_splits_chunks_and_ends() {
        let (tx, rx) = mpsc::channel();
        let mut r = ChannelReader::new(rx);
        tx.send(b"hello".to_vec()).unwrap();
        tx.send(Vec::new()).unwrap();
        tx.send(b"!".to_vec()).unwrap();
        drop(tx);
        let mut buf = [0u8; 3];
        assert_eq!(r.read(&mut buf).unwrap(), 3);
        assert_eq!(&buf, b"hel");
        assert_eq!(r.read(&mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"lo");
        // An empty chunk is skipped, not taken as the end.
        assert_eq!(r.read(&mut buf).unwrap(), 1);
        assert_eq!(buf[0], b'!');
        assert_eq!(r.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn test_backend_records_and_ends() {
        let b = TestBackend::new(true);
        assert!(b.redraws_with_absolute_positions());
        let mut r = b.take_reader().unwrap();
        assert!(b.take_reader().is_err());
        b.output(b"out");
        b.write(b"in").unwrap();
        b.resize(TermSize::new(3, 4)).unwrap();
        assert_eq!(b.take_written(), b"in");
        assert_eq!(b.sizes(), vec![TermSize::new(3, 4)]);
        assert_eq!(b.wait_end(Duration::ZERO), None);
        b.end(ExitStatus::disconnected("weg"));
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"out");
        assert_eq!(
            b.wait_end(Duration::ZERO),
            Some(ExitStatus::disconnected("weg"))
        );
        // Ended: input fails, a later kill keeps the first status.
        assert!(b.write(b"x").is_err());
        b.kill();
        assert!(b.killed());
        assert_eq!(
            b.wait_end(Duration::ZERO),
            Some(ExitStatus::disconnected("weg"))
        );
    }
}
