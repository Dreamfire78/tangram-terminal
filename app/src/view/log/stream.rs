//! Output streams of `tt view`: `befehl | tt view` and `tt view -- befehl …` show the
//! output live in a log block.
//!
//! - A [`Feed`] is the bounded buffer between the thread that reads the stream and the view: it
//!   always takes what comes (a hidden block never stalls the command), and when the view does
//!   not take the lines (not drawn) the oldest ones go ([`MAX_QUEUE_LINES`],
//!   [`MAX_QUEUE_BYTES`]); the view shows how many were left out.
//! - [`Splitter`] cuts the bytes of both channels into lines, each channel on its own (a line of
//!   standard error never splits a line of standard output). Every line is decoded on its own
//!   like a log file: UTF-8, else Windows-1252 if it looks like text, else lossily
//!   (`tangram_fs::decode_log_text`).
//! - The readers: a local `tt` on the instance's pipe/socket ([`read_local`], frames of
//!   `tangram_proto::pipe`), a remote one through the helper connection ([`read_remote`],
//!   `SHELL_STREAM` with credits). Closing the block sets [`Feed::close`]: the reader drops the
//!   connection, `tt` sees the end and stops its command.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tangram_proto::pipe::{Channel, Frame, FrameReader, StreamEnd};
use tangram_proto::{Connection, Item, Reply, Request, StreamMsg};

use super::model::{self, NewLine};
use super::rules::RuleSet;

/// Lines the feed keeps for the view at most: as many as the view keeps in memory.
pub(crate) const MAX_QUEUE_LINES: usize = model::MAX_LINES;
/// Text the feed keeps for the view at most (long lines).
pub(crate) const MAX_QUEUE_BYTES: usize = 64 << 20;
/// A line without its line break is shown after this long without new data (a prompt, a
/// progress line).
const FLUSH_IDLE: Duration = Duration::from_millis(250);
/// How often a reader looks whether the block was closed.
const READ_TICK: Duration = Duration::from_millis(250);
/// Chunks a remote stream may send ahead (32 KiB each).
const REMOTE_WINDOW: u32 = 8;
/// How long a remote stream may wait for its helper connection.
const CONNECT_WAIT: Duration = Duration::from_secs(5);

type Waker = Arc<dyn Fn() + Send + Sync>;

/// A local `tt` connection after its request was accepted.
pub(crate) trait StreamConn: Send {
    /// Reads what came; `WouldBlock`/`TimedOut` after a short wait without data, `Ok(0)` at the
    /// end.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
}

/// What the view takes from the feed.
#[derive(Debug, Default)]
pub(crate) struct Taken {
    pub lines: Vec<NewLine>,
    /// Lines left out before `lines` (the feed was full).
    pub skipped: u64,
    /// The stream ended (after `lines`).
    pub end: Option<StreamEnd>,
}

#[derive(Default)]
struct FeedState {
    lines: VecDeque<NewLine>,
    bytes: usize,
    skipped: u64,
    end: Option<StreamEnd>,
}

/// The buffer between a stream reader and its view.
pub(crate) struct Feed {
    state: Mutex<FeedState>,
    closed: AtomicBool,
    rules: Mutex<Arc<RuleSet>>,
    waker: Waker,
    max_lines: usize,
    max_bytes: usize,
}

impl Feed {
    pub fn new(rules: Arc<RuleSet>, waker: Waker) -> Arc<Self> {
        Self::with_limits(rules, waker, MAX_QUEUE_LINES, MAX_QUEUE_BYTES)
    }

    fn with_limits(
        rules: Arc<RuleSet>,
        waker: Waker,
        max_lines: usize,
        max_bytes: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FeedState::default()),
            closed: AtomicBool::new(false),
            rules: Mutex::new(rules),
            waker,
            max_lines,
            max_bytes,
        })
    }

    /// The rules the reader gives new lines their levels with.
    pub fn rules(&self) -> Arc<RuleSet> {
        self.rules.lock().map(|r| r.clone()).unwrap_or_default()
    }

    pub fn set_rules(&self, rules: Arc<RuleSet>) {
        if let Ok(mut r) = self.rules.lock() {
            *r = rules;
        }
    }

    /// New lines; the oldest go when the feed is full.
    pub fn push(&self, lines: Vec<NewLine>) {
        if lines.is_empty() {
            return;
        }
        if let Ok(mut s) = self.state.lock() {
            for l in lines {
                s.bytes += l.text.len();
                s.lines.push_back(l);
            }
            while s.lines.len() > self.max_lines || (s.bytes > self.max_bytes && s.lines.len() > 1)
            {
                if let Some(l) = s.lines.pop_front() {
                    s.bytes -= l.text.len();
                    s.skipped += 1;
                }
            }
        }
        (self.waker)();
    }

    /// The stream ended (once; later calls change nothing).
    pub fn finish(&self, end: StreamEnd) {
        if let Ok(mut s) = self.state.lock()
            && s.end.is_none()
        {
            s.end = Some(end);
        }
        (self.waker)();
    }

    /// Everything that came since the last call.
    pub fn take(&self) -> Taken {
        let Ok(mut s) = self.state.lock() else {
            return Taken::default();
        };
        s.bytes = 0;
        Taken {
            lines: std::mem::take(&mut s.lines).into(),
            skipped: std::mem::take(&mut s.skipped),
            end: s.end.take(),
        }
    }

    /// The block was closed: the reader ends and drops its connection.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

/// Splits the bytes of both channels into lines (each channel on its own) and numbers them in
/// the order they are complete.
#[derive(Default)]
pub(crate) struct Splitter {
    bufs: [Vec<u8>; 2],
    next: u64,
}

fn slot(c: Channel) -> usize {
    match c {
        Channel::Out => 0,
        Channel::Err => 1,
    }
}

const CHANNELS: [Channel; 2] = [Channel::Out, Channel::Err];

/// Where a line without a line break is cut: at most [`model::MAX_LINE_BYTES`], not inside a
/// UTF-8 sequence.
fn cut_point(b: &[u8]) -> usize {
    let max = model::MAX_LINE_BYTES.min(b.len());
    let mut i = max;
    // `b[i]` starts the next piece: not a continuation byte (a sequence has at most 4 bytes).
    while i > max.saturating_sub(3) && i < b.len() && (b[i] & 0xC0) == 0x80 {
        i -= 1;
    }
    if i == 0 { max } else { i }
}

impl Splitter {
    pub fn new() -> Self {
        Self::default()
    }

    fn line(&mut self, bytes: &[u8], channel: Channel, rules: &RuleSet, out: &mut Vec<NewLine>) {
        let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        let text = tangram_fs::decode_log_text(bytes);
        // A byte order mark (Windows PowerShell writes one at the start of a pipe) is no text.
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
        out.push(model::stream_line(text, self.next, channel, rules));
        self.next += 1;
    }

    /// Bytes of `channel`: the complete lines go to `out`, the rest waits for more. A line
    /// longer than [`model::MAX_LINE_BYTES`] is shown in pieces.
    pub fn push(&mut self, channel: Channel, data: &[u8], rules: &RuleSet, out: &mut Vec<NewLine>) {
        let mut buf = std::mem::take(&mut self.bufs[slot(channel)]);
        buf.extend_from_slice(data);
        let mut at = 0;
        while at < buf.len() {
            match buf[at..].iter().position(|&b| b == b'\n') {
                Some(i) => {
                    self.line(&buf[at..at + i], channel, rules, out);
                    at += i + 1;
                }
                None if buf.len() - at >= model::MAX_LINE_BYTES => {
                    let n = cut_point(&buf[at..]);
                    self.line(&buf[at..at + n], channel, rules, out);
                    at += n;
                }
                None => break,
            }
        }
        buf.drain(..at);
        self.bufs[slot(channel)] = buf;
    }

    /// Lines without a line break (the end, or nothing came for a while).
    pub fn flush(&mut self, rules: &RuleSet, out: &mut Vec<NewLine>) {
        for c in CHANNELS {
            let buf = std::mem::take(&mut self.bufs[slot(c)]);
            if !buf.is_empty() {
                self.line(&buf, c, rules, out);
            }
        }
    }

    pub fn has_partial(&self) -> bool {
        self.bufs.iter().any(|b| !b.is_empty())
    }
}

/// What a reader does with data and with the time between data.
struct Reader {
    feed: Arc<Feed>,
    splitter: Splitter,
    last_data: Instant,
}

impl Reader {
    fn new(feed: Arc<Feed>) -> Self {
        Self {
            feed,
            splitter: Splitter::new(),
            last_data: Instant::now(),
        }
    }

    fn data(&mut self, channel: Channel, bytes: &[u8]) {
        let rules = self.feed.rules();
        let mut out = Vec::new();
        self.splitter.push(channel, bytes, &rules, &mut out);
        self.feed.push(out);
        self.last_data = Instant::now();
    }

    /// Nothing came for a tick: an open line is shown after [`FLUSH_IDLE`].
    fn idle(&mut self) {
        if self.splitter.has_partial() && self.last_data.elapsed() >= FLUSH_IDLE {
            self.flush();
        }
    }

    fn flush(&mut self) {
        let rules = self.feed.rules();
        let mut out = Vec::new();
        self.splitter.flush(&rules, &mut out);
        self.feed.push(out);
    }

    fn end(&mut self, end: StreamEnd) {
        self.flush();
        self.feed.finish(end);
    }
}

/// Reads a local `tt` connection until the stream ends or the block is closed (then the
/// connection is dropped: `tt` ends its command). Runs on a thread of its own.
pub(crate) fn read_local(mut conn: Box<dyn StreamConn>, feed: Arc<Feed>) {
    let mut r = Reader::new(feed);
    let mut frames = FrameReader::new();
    let mut buf = vec![0u8; tangram_proto::pipe::MAX_FRAME];
    loop {
        if r.feed.is_closed() {
            return;
        }
        match conn.read(&mut buf) {
            Ok(0) => return r.end(StreamEnd::Lost),
            Ok(n) => {
                frames.push(&buf[..n]);
                loop {
                    match frames.next_frame() {
                        Ok(Some(Frame::Data { channel, bytes })) => r.data(channel, &bytes),
                        Ok(Some(Frame::End(end))) => {
                            // `tt` waits for this before it ends (its exit code).
                            let _ = conn.write_all(&Frame::Ack.to_bytes());
                            return r.end(end);
                        }
                        Ok(Some(Frame::Ack | Frame::Unknown(_))) => {}
                        Ok(None) => break,
                        Err(_) => return r.end(StreamEnd::Lost),
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                r.idle()
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return r.end(StreamEnd::Lost),
        }
    }
}

/// Takes the stream `stream` the helper announced and reads it until it ends or the block is
/// closed (dropping the stream handle cancels it: the helper closes the `tt` connection).
/// `connect`: the helper connection (blocks). Runs on a thread of its own.
pub(crate) fn read_remote(
    connect: impl FnOnce(Duration) -> Option<Connection>,
    stream: u64,
    feed: Arc<Feed>,
) {
    let mut r = Reader::new(feed);
    let Some(conn) = connect(CONNECT_WAIT) else {
        return r.end(StreamEnd::Lost);
    };
    let Ok((handle, rx)) = conn.stream_channel(&Request::ShellStream {
        stream,
        window: REMOTE_WINDOW,
    }) else {
        return r.end(StreamEnd::Lost);
    };
    loop {
        if r.feed.is_closed() {
            drop(handle);
            return;
        }
        match rx.recv_timeout(READ_TICK) {
            Ok(StreamMsg::Item(Item::ShellData { channel, bytes })) => {
                r.data(channel, &bytes);
                if !handle.credit(1) {
                    return r.end(StreamEnd::Lost);
                }
            }
            Ok(StreamMsg::Item(_)) => {}
            Ok(StreamMsg::End(Ok(Reply::ShellEnd(end)))) => return r.end(end),
            Ok(StreamMsg::End(_)) | Err(RecvTimeoutError::Disconnected) => {
                return r.end(StreamEnd::Lost);
            }
            Err(RecvTimeoutError::Timeout) => r.idle(),
        }
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
