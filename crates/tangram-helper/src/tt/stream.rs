//! Output streams of `tt view` in remote shells: `befehl | tt view` and `tt view -- befehl …`.
//!
//! ```text
//!   tt (this binary)  ──request──▶ helper: offers the connection under a number  ──EVENT Stream──▶ program
//!   frames (pipe)     ──socket──▶  helper: SHELL_STREAM, one chunk per credit    ──ITEM ShellData──▶ log view
//!                     ◀──close──   CANCEL (block closed)                         ◀──CANCEL──
//! ```
//!
//! * The request on the `tt` socket: `u8` version | `u8` 3 (stream) | `str` title | `u8` kind. An older helper reads
//!   3 as an unknown mode and answers "bad request": `tt` then says that the helper is too old.
//! * The helper only offers streams when the program named `shell.stream` in its `HELLO`; else `tt` hears
//!   [`TtError::NoStreams`] at once (an older program would drop the event).
//! * After the answer, the same connection carries the frames of [`tangram_proto::pipe`]. The helper keeps the
//!   connection waiting for the program ([`Streams`]) for [`CLAIM_LIMIT`]; reading happens only while the program
//!   gives credits, so a slow program slows the command down instead of filling memory.
//! * Nothing here runs a command for the program: only the `tt` process starts what the user typed in his shell.

use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use tangram_proto::pipe::{
    Channel, Frame, FrameReader, MAX_TITLE, StreamEnd, StreamKind, clean_title,
};
use tangram_proto::wire::{DecodeError, DecodeResult, Decoder, Encoder};

use super::{TtError, VERSION};

/// Mode byte of a stream request (after the version; 1 and 2 are `view`/`edit`).
pub const MODE_STREAM: u8 = 3;
/// How long an offered stream waits for the program to take it.
pub const CLAIM_LIMIT: Duration = Duration::from_secs(10);
/// Streams waiting or running at the same time, per helper session.
pub const MAX_STREAMS: usize = 16;
/// How long one read of the `tt` connection waits before the helper looks at cancellation again.
pub const READ_TICK: Duration = Duration::from_millis(250);
/// How long `tt` waits for the acknowledgement of its end.
pub const ACK_LIMIT: Duration = Duration::from_secs(10);

/// The stream request of `tt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamRequest {
    /// What kind of stream.
    pub kind: StreamKind,
    /// The command line as typed (empty for a pipe).
    pub title: String,
}

impl StreamRequest {
    /// The encoded request, without the length prefix.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u8(VERSION);
        e.u8(MODE_STREAM);
        e.str(&self.title);
        e.u8(self.kind.code());
        e.into_bytes()
    }

    /// `None`: not a stream request (an open request, handled as before).
    pub fn from_bytes(bytes: &[u8]) -> Option<DecodeResult<Self>> {
        if bytes.len() < 2 || bytes[1] != MODE_STREAM {
            return None;
        }
        let mut d = Decoder::new(bytes);
        Some((|| {
            let v = d.u8()?;
            if v != VERSION {
                return Err(DecodeError::UnknownTag {
                    what: "tt request version",
                    tag: v.into(),
                });
            }
            d.u8()?;
            let title = d.str()?;
            let k = d.u8()?;
            let kind = StreamKind::from_code(k).ok_or(DecodeError::UnknownTag {
                what: "stream kind",
                tag: k.into(),
            })?;
            Ok(Self { kind, title })
        })())
    }
}

/// The helper's side of one `tt` connection after the answer.
pub trait StreamConn: Send {
    /// Reads what is there, waiting at most about [`READ_TICK`]: `Ok(0)` at the end, `Err` with
    /// `WouldBlock`/`TimedOut` when nothing came.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    /// Writes all of `data`.
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Ends the connection at once (`tt` sees the end and stops its command).
    fn close(&mut self);
}

#[derive(Default)]
struct Inner {
    next: u64,
    waiting: HashMap<u64, (Box<dyn StreamConn>, Instant)>,
    running: usize,
}

/// The streams of one helper session: offered (waiting for the program) and running.
#[derive(Default)]
pub struct Streams {
    inner: Mutex<Inner>,
}

impl Streams {
    /// No stream yet.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        tangram_base::lock(&self.inner)
    }

    /// Keeps `conn` under a new number for the program; `None` when there are too many streams.
    pub fn offer(&self, conn: Box<dyn StreamConn>, now: Instant) -> Option<u64> {
        let mut s = self.lock();
        if s.waiting.len() + s.running >= MAX_STREAMS {
            return None;
        }
        s.next += 1;
        let id = s.next;
        s.waiting.insert(id, (conn, now));
        Some(id)
    }

    /// The program takes stream `id` (it counts as running until [`Streams::done`]).
    pub fn take(&self, id: u64) -> Option<Box<dyn StreamConn>> {
        let mut s = self.lock();
        let (conn, _) = s.waiting.remove(&id)?;
        s.running += 1;
        Some(conn)
    }

    /// The time to take stream `id` starts now (announcing it took long).
    pub fn announced(&self, id: u64, now: Instant) {
        if let Some((_, t)) = self.lock().waiting.get_mut(&id) {
            *t = now;
        }
    }

    /// A taken stream ended.
    pub fn done(&self) {
        let mut s = self.lock();
        s.running = s.running.saturating_sub(1);
    }

    /// Closes the offers the program did not take within [`CLAIM_LIMIT`] (`tt` then ends with a message).
    pub fn expire(&self, now: Instant) {
        let old: Vec<Box<dyn StreamConn>> = {
            let mut s = self.lock();
            let ids: Vec<u64> = s
                .waiting
                .iter()
                .filter(|(_, (_, t))| now.saturating_duration_since(*t) >= CLAIM_LIMIT)
                .map(|(id, _)| *id)
                .collect();
            ids.iter()
                .filter_map(|id| s.waiting.remove(id).map(|(c, _)| c))
                .collect()
        };
        for mut c in old {
            c.close();
        }
    }

    /// Offers waiting now (tests).
    pub fn waiting(&self) -> usize {
        self.lock().waiting.len()
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        for (_, (mut c, _)) in self.lock().waiting.drain() {
            c.close();
        }
    }
}

/// What the helper does with a stream request (after the rate limit): checks it, offers the connection and
/// announces it with `emit` (`false`: the program is gone). `accepts`: the program named `shell.stream`.
pub fn offer_stream(
    streams: &Streams,
    accepts: bool,
    req: &StreamRequest,
    conn: Box<dyn StreamConn>,
    emit: &dyn Fn(Vec<u8>) -> bool,
) -> Result<(), TtError> {
    use tangram_proto::wire::Wire;
    if !accepts {
        return Err(TtError::NoStreams);
    }
    let title = clean_title(&req.title);
    let Some(id) = streams.offer(conn, Instant::now()) else {
        return Err(TtError::TooManyStreams);
    };
    let event = tangram_proto::shell::ShellEvent::Stream {
        stream: id,
        kind: req.kind,
        title,
    };
    if emit(event.to_bytes()) {
        streams.announced(id, Instant::now());
        Ok(())
    } else {
        if let Some(mut c) = streams.take(id) {
            c.close();
            streams.done();
        }
        Err(TtError::Gone)
    }
}

/// Why the helper stopped passing a stream on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// The program cancelled (the block was closed) or went away.
    Cancelled,
}

/// Passes the frames of a taken stream to the program: one data chunk per credit (`take_credit` blocks, `false`
/// when cancelled), `send` hands a chunk on (`false`: the program is gone). Ends with how `tt` ended; on
/// cancellation the connection is closed, so `tt` ends its command.
pub fn pump(
    conn: &mut dyn StreamConn,
    cancelled: &dyn Fn() -> bool,
    take_credit: &dyn Fn() -> bool,
    send: &dyn Fn(Channel, Vec<u8>) -> bool,
) -> Result<StreamEnd, Stopped> {
    let mut frames = FrameReader::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        // Whole frames first: one chunk per credit.
        loop {
            let frame = match frames.next_frame() {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(_) => {
                    conn.close();
                    return Ok(StreamEnd::Lost);
                }
            };
            match frame {
                Frame::Data { channel, bytes } => {
                    if !take_credit() || !send(channel, bytes) {
                        conn.close();
                        return Err(Stopped::Cancelled);
                    }
                }
                Frame::End(end) => {
                    let _ = conn.write_all(&Frame::Ack.to_bytes());
                    conn.close();
                    return Ok(end);
                }
                Frame::Ack | Frame::Unknown(_) => {}
            }
        }
        if cancelled() {
            conn.close();
            return Err(Stopped::Cancelled);
        }
        match conn.read(&mut buf) {
            Ok(0) => {
                conn.close();
                return Ok(StreamEnd::Lost);
            }
            Ok(n) => frames.push(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => {
                conn.close();
                return Ok(StreamEnd::Lost);
            }
        }
    }
}

/// How `tt` ends, decided once: the stream ended (the command's exit code) or the view was closed first (exit
/// code 1, with a message). Both the main thread and the watcher of the connection can see an end; without one
/// decision both would leave the process at the same time and the exit code would depend on which came first.
#[derive(Debug, Default)]
pub struct Fate(AtomicU8);

const RUNNING: u8 = 0;
const FINISHED: u8 = 1;
const CLOSED: u8 = 2;

impl Fate {
    fn settle(&self, to: u8) -> bool {
        match self
            .0
            .compare_exchange(RUNNING, to, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(now) => now == to,
        }
    }

    /// The stream ended; `false`: the view was closed before.
    pub fn finish(&self) -> bool {
        self.settle(FINISHED)
    }

    /// The view was closed; `false`: the stream had ended before.
    pub fn close(&self) -> bool {
        self.settle(CLOSED)
    }
}

/// The title `tt` sends for `tt view -- args…` (cut to [`MAX_TITLE`]).
pub fn title_of(command: Option<&[String]>) -> String {
    command.map_or_else(String::new, |c| {
        let t = tangram_proto::pipe::command_title(c);
        debug_assert!(t.len() <= MAX_TITLE);
        t
    })
}

#[cfg(unix)]
pub mod unix {
    //! The socket side: the helper's [`StreamConn`] and the `tt` client.

    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::process::{ExitCode, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Once, mpsc};

    use tangram_i18n::{Text, t};
    use tangram_proto::pipe::{Frame, FrameReader, StreamEnd, StreamKind};

    use super::super::{TtError, decode_reply, read_message, write_message};
    use super::{ACK_LIMIT, Fate, READ_TICK, StreamConn, StreamRequest};

    impl StreamConn for UnixStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            Read::read(self, buf)
        }

        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            Write::write_all(self, data)
        }

        fn close(&mut self) {
            let _ = self.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Prepares a `tt` connection for the stream (short reads, so cancellation is seen).
    pub fn conn(s: UnixStream) -> io::Result<Box<dyn StreamConn>> {
        s.set_read_timeout(Some(READ_TICK))?;
        s.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
        Ok(Box::new(s))
    }

    /// Whether standard input is a terminal (`tt view` without a path then needs one).
    pub fn stdin_is_terminal() -> bool {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal()
    }

    fn say(text: &Text) {
        eprintln!("{}", text.resolve());
    }

    /// `befehl | tt view` / `tt view -- befehl …` in a remote shell. Exit code: the command's, 0 for a pipe, 1 on
    /// an error or when the block was closed.
    pub fn run(socket: &std::path::Path, command: Option<Vec<String>>) -> ExitCode {
        let code = run_code(socket, command);
        ExitCode::from(u8::try_from(code & 0xff).unwrap_or(1))
    }

    fn run_code(socket: &std::path::Path, command: Option<Vec<String>>) -> i32 {
        let req = StreamRequest {
            kind: if command.is_some() {
                StreamKind::Command
            } else {
                StreamKind::Pipe
            },
            title: super::title_of(command.as_deref()),
        };
        let conn = match open(socket, &req) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("tt: {}", e.text().resolve());
                return 1;
            }
        };
        // Start the command only once the program takes its output.
        let mut child = None;
        if let Some(cmd) = &command {
            let Some((prog, args)) = cmd.split_first() else {
                return 2;
            };
            match std::process::Command::new(prog)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(c) => child = Some(c),
                Err(e) => {
                    say(&t::tt_stream::not_started(
                        Text::data(prog.as_str()),
                        Text::data(e.to_string()),
                    ));
                    // Tell the view why it ends.
                    let mut w = &conn;
                    let _ = w.write_all(&Frame::End(StreamEnd::Exit(127)).to_bytes());
                    return 127;
                }
            }
        }
        let pid = Arc::new(AtomicU32::new(child.as_ref().map_or(0, |c| c.id())));
        let fate = Arc::new(Fate::default());
        let (ack_tx, ack_rx) = mpsc::channel::<()>();
        // The watcher: an acknowledgement after the end, or the end of the connection (the block was closed).
        {
            let mut r = match conn.try_clone() {
                Ok(r) => r,
                Err(e) => {
                    say(&t::tt_stream::send_failed(Text::data(e.to_string())));
                    return 1;
                }
            };
            let (pid, fate) = (Arc::clone(&pid), Arc::clone(&fate));
            let _ = std::thread::Builder::new()
                .name("tt-watch".into())
                .stack_size(64 * 1024)
                .spawn(move || {
                    let _ = r.set_read_timeout(None);
                    let mut frames = FrameReader::new();
                    loop {
                        match tangram_proto::pipe::read_frame(&mut r, &mut frames) {
                            Ok(Some(Frame::Ack)) => {
                                let _ = ack_tx.send(());
                                return;
                            }
                            Ok(Some(_)) => {}
                            Ok(None) | Err(_) => break,
                        }
                    }
                    if fate.close() {
                        stop_command(pid.load(Ordering::Acquire));
                        closed();
                    }
                });
        }
        let mut w = &conn;
        let mut send = |f: &Frame| w.write_all(&f.to_bytes());
        let sent = match child.as_mut() {
            Some(c) => tangram_proto::pipe::forward_child(c, &mut send),
            None => tangram_proto::pipe::forward_input(&mut std::io::stdin().lock(), &mut send),
        };
        let end = match sent {
            Ok(end) => end,
            Err(_) => {
                if fate.close() {
                    stop_command(pid.load(Ordering::Acquire));
                }
                closed()
            }
        };
        // The view was closed first: the watcher is leaving with its exit code; leave the same way.
        if !fate.finish() {
            closed();
        }
        if send(&Frame::End(end)).is_ok() {
            let _ = ack_rx.recv_timeout(ACK_LIMIT);
        }
        end.exit_code()
    }

    /// Ends the command when the block was closed (`pid` 0: there is none).
    fn stop_command(pid: u32) {
        if let Ok(p) = libc::pid_t::try_from(pid)
            && p > 0
        {
            // SAFETY: plain signal to our own child.
            unsafe { libc::kill(p, libc::SIGTERM) };
        }
    }

    /// The block was closed: say so (once, whichever thread comes first), leave with exit code 1.
    fn closed() -> ! {
        static SAID: Once = Once::new();
        SAID.call_once(|| say(&t::tt_stream::closed()));
        std::process::exit(1)
    }

    /// Connects, sends the request and reads the answer.
    fn open(socket: &std::path::Path, req: &StreamRequest) -> Result<UnixStream, TtError> {
        let mut conn = UnixStream::connect(socket).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => TtError::NotConnected,
            _ => TtError::NoSocket {
                detail: e.to_string(),
            },
        })?;
        super::super::unix::check_peer(&conn).map_err(|e| TtError::ForeignSocket {
            detail: e.to_string(),
        })?;
        conn.set_read_timeout(Some(super::super::unix::reply_limit()))
            .and_then(|()| conn.set_write_timeout(Some(super::super::IO_TIMEOUT)))
            .map_err(|e| TtError::NoSocket {
                detail: e.to_string(),
            })?;
        write_message(&mut conn, &req.to_bytes()).map_err(|e| TtError::SendFailed {
            detail: e.to_string(),
        })?;
        let bytes = read_message(&mut conn).map_err(|e| match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => TtError::NoAnswer,
            _ => TtError::NoReply {
                detail: e.to_string(),
            },
        })?;
        match decode_reply(&bytes)? {
            Ok(()) => {}
            // An older helper does not know mode 3.
            Err(TtError::BadRequest { .. }) => return Err(TtError::HelperTooOld),
            Err(TtError::Legacy(_)) => return Err(TtError::HelperTooOld),
            Err(e) => return Err(e),
        }
        // Frames from now on: no time limit for writing (the program slows the command down by reading slowly).
        conn.set_write_timeout(None)
            .and_then(|()| conn.set_read_timeout(None))
            .map_err(|e| TtError::NoSocket {
                detail: e.to_string(),
            })?;
        Ok(conn)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A connection fed from a list of byte pieces; records what is written and whether it was closed.
    struct Fake {
        input: VecDeque<Vec<u8>>,
        written: Arc<Mutex<Vec<u8>>>,
        closed: Arc<AtomicBool>,
    }

    impl StreamConn for Fake {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.closed.load(Ordering::Acquire) {
                return Ok(0);
            }
            match self.input.pop_front() {
                Some(p) => {
                    buf[..p.len()].copy_from_slice(&p);
                    Ok(p.len())
                }
                None => Err(io::ErrorKind::WouldBlock.into()),
            }
        }
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            self.written.lock().unwrap().extend_from_slice(data);
            Ok(())
        }
        fn close(&mut self) {
            self.closed.store(true, Ordering::Release);
        }
    }

    fn fake(pieces: Vec<Vec<u8>>) -> (Fake, Arc<Mutex<Vec<u8>>>, Arc<AtomicBool>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(AtomicBool::new(false));
        (
            Fake {
                input: pieces.into(),
                written: written.clone(),
                closed: closed.clone(),
            },
            written,
            closed,
        )
    }

    #[test]
    fn requests_roundtrip_and_open_requests_are_left_alone() {
        let r = StreamRequest {
            kind: StreamKind::Command,
            title: "make -j8".into(),
        };
        assert_eq!(
            StreamRequest::from_bytes(&r.to_bytes()).unwrap().unwrap(),
            r
        );
        let open = super::super::Request {
            mode: tangram_proto::shell::OpenMode::View,
            path: "/x".into(),
        };
        use tangram_proto::wire::Wire;
        assert!(StreamRequest::from_bytes(&open.to_bytes()).is_none());
        // An older helper sees mode 3 as an unknown mode (a bad request).
        assert!(super::super::Request::from_bytes(&r.to_bytes()).is_err());
    }

    #[test]
    fn frames_go_on_one_per_credit_and_the_end_is_acknowledged() {
        let mut bytes = Vec::new();
        for i in 0..3u8 {
            bytes.extend(
                Frame::Data {
                    channel: if i == 1 { Channel::Err } else { Channel::Out },
                    bytes: vec![b'a' + i; 5],
                }
                .to_bytes(),
            );
        }
        bytes.extend(Frame::End(StreamEnd::Exit(4)).to_bytes());
        // In odd pieces, with silence in between.
        let pieces: Vec<Vec<u8>> = bytes.chunks(7).map(<[u8]>::to_vec).collect();
        let (mut c, written, closed) = fake(pieces);
        let credits = AtomicUsize::new(0);
        let got = Mutex::new(Vec::new());
        let end = pump(
            &mut c,
            &|| false,
            &|| {
                credits.fetch_add(1, Ordering::Relaxed);
                true
            },
            &|ch, b| {
                got.lock().unwrap().push((ch, b));
                true
            },
        )
        .unwrap();
        assert_eq!(end, StreamEnd::Exit(4));
        assert_eq!(credits.load(Ordering::Relaxed), 3);
        let got = got.into_inner().unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[1], (Channel::Err, b"bbbbb".to_vec()));
        assert_eq!(*written.lock().unwrap(), Frame::Ack.to_bytes());
        assert!(closed.load(Ordering::Acquire));
    }

    #[test]
    fn cancelling_closes_the_connection_and_a_vanished_sender_is_lost() {
        let (mut c, _, closed) = fake(Vec::new());
        assert_eq!(
            pump(&mut c, &|| true, &|| true, &|_, _| true),
            Err(Stopped::Cancelled)
        );
        assert!(closed.load(Ordering::Acquire));
        // No credit (cancelled while waiting for one).
        let data = Frame::Data {
            channel: Channel::Out,
            bytes: b"x".to_vec(),
        }
        .to_bytes();
        let (mut c, _, closed) = fake(vec![data]);
        assert_eq!(
            pump(&mut c, &|| false, &|| false, &|_, _| true),
            Err(Stopped::Cancelled)
        );
        assert!(closed.load(Ordering::Acquire));
        // The sender closed without an end.
        let (mut c, _, closed) = fake(Vec::new());
        closed.store(true, Ordering::Release);
        assert_eq!(
            pump(&mut c, &|| false, &|| true, &|_, _| true),
            Ok(StreamEnd::Lost)
        );
    }

    #[test]
    fn the_end_of_tt_is_decided_once() {
        let f = Fate::default();
        assert!(f.finish());
        assert!(f.finish(), "the same end again");
        assert!(!f.close(), "closed after the end: the end stands");
        let f = Fate::default();
        assert!(f.close());
        assert!(f.close());
        assert!(!f.finish(), "ended after the close: the close stands");
        // Both threads at the same time: exactly one wins.
        for _ in 0..200 {
            let f = Arc::new(Fate::default());
            let g = Arc::clone(&f);
            let t = std::thread::spawn(move || g.close());
            let finished = f.finish();
            let closed = t.join().unwrap();
            assert_ne!(finished, closed);
        }
    }

    #[test]
    fn offers_are_limited_expire_and_need_a_program_that_takes_them() {
        let s = Streams::new();
        let req = StreamRequest {
            kind: StreamKind::Pipe,
            title: String::new(),
        };
        let emitted = Mutex::new(Vec::new());
        let emit = |b: Vec<u8>| {
            emitted.lock().unwrap().push(b);
            true
        };
        let (c, _, _) = fake(Vec::new());
        assert_eq!(
            offer_stream(&s, false, &req, Box::new(c), &emit),
            Err(TtError::NoStreams)
        );
        for _ in 0..MAX_STREAMS {
            let (c, _, _) = fake(Vec::new());
            offer_stream(&s, true, &req, Box::new(c), &emit).unwrap();
        }
        let (c, _, _) = fake(Vec::new());
        assert_eq!(
            offer_stream(&s, true, &req, Box::new(c), &emit),
            Err(TtError::TooManyStreams)
        );
        use tangram_proto::wire::Wire;
        let first =
            tangram_proto::shell::ShellEvent::from_bytes(&emitted.lock().unwrap()[0]).unwrap();
        let tangram_proto::shell::ShellEvent::Stream { stream, kind, .. } = first else {
            panic!("{first:?}")
        };
        assert_eq!(kind, StreamKind::Pipe);
        assert!(s.take(stream).is_some());
        assert!(s.take(stream).is_none(), "taken once");
        s.done();
        assert_eq!(s.waiting(), MAX_STREAMS - 1);
        s.expire(Instant::now() + CLAIM_LIMIT);
        assert_eq!(s.waiting(), 0);
        // The program went away while announcing: the offer is withdrawn.
        let (c, _, closed) = fake(Vec::new());
        assert_eq!(
            offer_stream(&s, true, &req, Box::new(c), &|_| false),
            Err(TtError::Gone)
        );
        assert!(closed.load(Ordering::Acquire));
        assert_eq!(s.waiting(), 0);
    }
}
