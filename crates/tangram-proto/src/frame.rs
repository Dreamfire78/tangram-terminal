//! Framing: `u32` length (LE, counts everything after it) | `u8` kind | `u8` flags | `u64` id (LE) |
//! payload. Messages larger than one fragment are split into frames with the `MORE` flag and reassembled per ID.
//! A single writer thread per side interleaves the fragments of different IDs (round-robin, in order per ID).

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{self, Read, Write};
use std::sync::mpsc;

/// Sent by the helper before its first frame.
pub const HELPER_MAGIC: [u8; 8] = *b"\0TNGRHLP";
/// Sent by the client before its first frame.
pub const CLIENT_MAGIC: [u8; 8] = *b"\0TNGRCLI";
/// Foreign output the client skips before the helper magic (login scripts printing to stdout).
pub const MAX_PREAMBLE_SKIP: usize = 64 * 1024;

/// Bytes after the length field that belong to the header.
pub const HEADER_LEN: usize = 1 + 1 + 8;
/// Largest accepted frame (value of the length field). Larger means a corrupt stream.
pub const MAX_FRAME: usize = 1 << 20;
/// Payload size of one fragment the writer produces.
pub const DEFAULT_FRAGMENT: usize = 64 * 1024;
/// Most messages a receiver assembles at the same time (distinct IDs with outstanding fragments). An honest
/// writer has at most one open message per ID with queued data: the helper serves at most `max_inflight` (256)
/// requests at once, plus events; the program never runs that many fragmented requests. Four times that leaves
/// ample room, while empty fragments with ever new IDs (which cost no payload bytes) can no longer grow memory
/// without bound.
pub const MAX_PARTIAL: usize = 1024;

/// Flag: more fragments of this message follow.
pub const FLAG_MORE: u8 = 0x01;

/// Kind of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// First message of the client: the protocol versions it speaks and its limits ([`crate::msg::Hello`]).
    Hello,
    /// Answer of the helper to `HELLO`: the version chosen and the helper's capabilities.
    Welcome,
    /// Answer of the helper to `HELLO` when no version is common.
    Reject,
    /// A request of the client; its ID names the request.
    Request,
    /// The client gives up request `id`.
    Cancel,
    /// The client allows the helper to send that many more chunks of stream `id` ([`crate::msg::encode_credit`]).
    Credit,
    /// The final answer to a request.
    Response,
    /// One element of a stream.
    Item,
    /// A message of the helper that belongs to no request.
    Event,
}

impl Kind {
    /// The byte that stands for the kind in the frame header.
    pub fn code(self) -> u8 {
        match self {
            Kind::Hello => 1,
            Kind::Welcome => 2,
            Kind::Reject => 3,
            Kind::Request => 4,
            Kind::Cancel => 5,
            Kind::Credit => 6,
            Kind::Response => 7,
            Kind::Item => 8,
            Kind::Event => 9,
        }
    }

    /// The kind for a header byte; `None` if it is unknown.
    pub fn from_code(c: u8) -> Option<Kind> {
        Some(match c {
            1 => Kind::Hello,
            2 => Kind::Welcome,
            3 => Kind::Reject,
            4 => Kind::Request,
            5 => Kind::Cancel,
            6 => Kind::Credit,
            7 => Kind::Response,
            8 => Kind::Item,
            9 => Kind::Event,
            _ => return None,
        })
    }
}

/// Fatal stream error: the connection cannot continue.
#[derive(Debug)]
pub enum FrameError {
    /// Reading or writing the stream failed.
    Io(io::Error),
    /// Clean end of input at a frame boundary.
    Eof,
    /// Length field larger than `MAX_FRAME` or smaller than the header.
    BadLength(u64),
    /// The kind byte of the header is not known.
    UnknownKind(u8),
    /// The flags byte of the header has bits that are not defined.
    UnknownFlags(u8),
    /// The reassembled message would exceed the receiver's limit.
    MessageTooLarge {
        /// ID of the message.
        id: u64,
        /// The limit in bytes.
        limit: usize,
    },
    /// A fragment of another kind arrived while a message with this ID was being assembled.
    KindMismatch {
        /// ID of the message.
        id: u64,
    },
    /// A fragment would open more than `limit` half-assembled messages at once.
    TooManyPartial {
        /// ID of the message.
        id: u64,
        /// The limit.
        limit: usize,
    },
    /// The magic bytes were not found.
    BadMagic,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "i/o error: {e}"),
            FrameError::Eof => f.write_str("end of stream"),
            FrameError::BadLength(n) => write!(f, "invalid frame length {n}"),
            FrameError::UnknownKind(k) => write!(f, "unknown frame kind {k}"),
            FrameError::UnknownFlags(fl) => write!(f, "unknown frame flags {fl:#x}"),
            FrameError::MessageTooLarge { id, limit } => {
                write!(f, "message {id} exceeds limit of {limit} bytes")
            }
            FrameError::KindMismatch { id } => write!(f, "fragment kind mismatch for message {id}"),
            FrameError::TooManyPartial { id, limit } => {
                write!(
                    f,
                    "message {id} exceeds limit of {limit} half-assembled messages"
                )
            }
            FrameError::BadMagic => f.write_str("protocol magic not found"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        FrameError::Io(e)
    }
}

/// One frame as read from the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// What the frame is.
    pub kind: Kind,
    /// More fragments of the message follow.
    pub more: bool,
    /// ID of the message.
    pub id: u64,
    /// The bytes of this fragment.
    pub payload: Vec<u8>,
}

/// A complete (reassembled) message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// What the message is.
    pub kind: Kind,
    /// ID of the message.
    pub id: u64,
    /// All bytes, fragments joined.
    pub payload: Vec<u8>,
}

/// Write one frame (no fragmentation; `payload` must fit into `MAX_FRAME`).
pub fn write_frame(
    w: &mut impl Write,
    kind: Kind,
    more: bool,
    id: u64,
    payload: &[u8],
) -> io::Result<()> {
    let len = HEADER_LEN + payload.len();
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    let mut head = [0u8; 4 + HEADER_LEN];
    head[..4].copy_from_slice(&(len as u32).to_le_bytes());
    head[4] = kind.code();
    head[5] = if more { FLAG_MORE } else { 0 };
    head[6..14].copy_from_slice(&id.to_le_bytes());
    w.write_all(&head)?;
    w.write_all(payload)
}

/// Write a whole message, split into fragments of `fragment` bytes (blocking, not interleaved).
pub fn write_message(
    w: &mut impl Write,
    kind: Kind,
    id: u64,
    payload: &[u8],
    fragment: usize,
) -> io::Result<()> {
    let fragment = fragment.clamp(1, MAX_FRAME - HEADER_LEN);
    let mut rest = payload;
    loop {
        let n = rest.len().min(fragment);
        let (head, tail) = rest.split_at(n);
        write_frame(w, kind, !tail.is_empty(), id, head)?;
        if tail.is_empty() {
            return Ok(());
        }
        rest = tail;
    }
}

/// Fill `buf` completely; `Ok(false)` on EOF before the first byte.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> Result<bool, FrameError> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) if got == 0 => return Ok(false),
            Ok(0) => {
                return Err(FrameError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "stream ended inside a frame",
                )));
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
    Ok(true)
}

/// Read one frame. `Err(Eof)` at a clean frame boundary.
pub fn read_frame(r: &mut impl Read) -> Result<Frame, FrameError> {
    let mut len = [0u8; 4];
    if !read_full(r, &mut len)? {
        return Err(FrameError::Eof);
    }
    let len = u32::from_le_bytes(len) as usize;
    if !(HEADER_LEN..=MAX_FRAME).contains(&len) {
        return Err(FrameError::BadLength(len as u64));
    }
    let mut head = [0u8; HEADER_LEN];
    if !read_full(r, &mut head)? {
        return Err(FrameError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "stream ended inside a frame",
        )));
    }
    let kind = Kind::from_code(head[0]).ok_or(FrameError::UnknownKind(head[0]))?;
    let flags = head[1];
    if flags & !FLAG_MORE != 0 {
        return Err(FrameError::UnknownFlags(flags));
    }
    let mut id = [0u8; 8];
    id.copy_from_slice(&head[2..10]);
    let mut payload = vec![0u8; len - HEADER_LEN];
    if !payload.is_empty() && !read_full(r, &mut payload)? {
        return Err(FrameError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "stream ended inside a frame",
        )));
    }
    Ok(Frame {
        kind,
        more: flags & FLAG_MORE != 0,
        id: u64::from_le_bytes(id),
        payload,
    })
}

/// Read the 8 magic bytes; with `skip > 0` up to `skip` foreign bytes before them are ignored.
pub fn read_magic(r: &mut impl Read, magic: &[u8; 8], skip: usize) -> Result<(), FrameError> {
    read_magic_with(r, magic, skip, |_| true)
}

/// Like `read_magic`; `inspect` sees every byte read (the magic included) and stops reading with `BadMagic` by
/// returning `false` (e.g. when the peer echoes our own magic).
pub fn read_magic_with(
    r: &mut impl Read,
    magic: &[u8; 8],
    skip: usize,
    mut inspect: impl FnMut(u8) -> bool,
) -> Result<(), FrameError> {
    let mut window: VecDeque<u8> = VecDeque::with_capacity(8);
    let mut seen = 0usize;
    let mut b = [0u8; 1];
    loop {
        if !read_full(r, &mut b)? {
            return Err(FrameError::Eof);
        }
        if window.len() == 8 {
            window.pop_front();
        }
        window.push_back(b[0]);
        seen += 1;
        if window.len() == 8 && window.iter().eq(magic.iter()) {
            return Ok(());
        }
        if !inspect(b[0]) {
            return Err(FrameError::BadMagic);
        }
        if seen >= skip + 8 {
            return Err(FrameError::BadMagic);
        }
    }
}

/// Reads frames and reassembles fragmented messages (per ID), enforcing `max_message` per message, twice that
/// for all half-assembled messages together and at most [`MAX_PARTIAL`] of them (a peer cannot make us buffer
/// without bound).
pub struct MessageReader<R> {
    inner: R,
    max_message: usize,
    partial: HashMap<u64, (Kind, Vec<u8>)>,
    /// Bytes held in `partial`.
    buffered: usize,
}

impl<R: Read> MessageReader<R> {
    /// A reader of messages from `inner` that accepts messages up to `max_message` bytes.
    pub fn new(inner: R, max_message: usize) -> Self {
        Self {
            inner,
            max_message,
            partial: HashMap::new(),
            buffered: 0,
        }
    }

    /// Changes the limit for the size of a message, in bytes.
    pub fn set_max_message(&mut self, max: usize) {
        self.max_message = max;
    }

    fn max_buffered(&self) -> usize {
        self.max_message.saturating_mul(2)
    }

    /// The stream that is read.
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    /// Next complete message. Errors are fatal for the connection.
    pub fn read(&mut self) -> Result<Message, FrameError> {
        loop {
            let f = read_frame(&mut self.inner)?;
            let limit = self.max_message;
            if f.more && self.buffered + f.payload.len() > self.max_buffered() {
                return Err(FrameError::MessageTooLarge {
                    id: f.id,
                    limit: self.max_buffered(),
                });
            }
            let complete = match self.partial.remove(&f.id) {
                Some((kind, mut buf)) => {
                    self.buffered -= buf.len();
                    if kind != f.kind {
                        return Err(FrameError::KindMismatch { id: f.id });
                    }
                    if buf.len() + f.payload.len() > limit {
                        return Err(FrameError::MessageTooLarge { id: f.id, limit });
                    }
                    buf.extend_from_slice(&f.payload);
                    if f.more {
                        self.buffered += buf.len();
                        self.partial.insert(f.id, (kind, buf));
                        None
                    } else {
                        Some(buf)
                    }
                }
                None => {
                    if f.payload.len() > limit {
                        return Err(FrameError::MessageTooLarge { id: f.id, limit });
                    }
                    if f.more {
                        if self.partial.len() >= MAX_PARTIAL {
                            return Err(FrameError::TooManyPartial {
                                id: f.id,
                                limit: MAX_PARTIAL,
                            });
                        }
                        self.buffered += f.payload.len();
                        self.partial.insert(f.id, (f.kind, f.payload));
                        None
                    } else {
                        Some(f.payload)
                    }
                }
            };
            if let Some(payload) = complete {
                return Ok(Message {
                    kind: f.kind,
                    id: f.id,
                    payload,
                });
            }
        }
    }
}

/// Queue of outgoing messages served by one writer thread. Sending never blocks.
#[derive(Clone, Debug)]
pub struct Outbox {
    tx: mpsc::Sender<Message>,
}

impl Outbox {
    /// Start the writer thread. It ends when all `Outbox` clones are dropped or a write fails.
    pub fn spawn<W: Write + Send + 'static>(
        writer: W,
        fragment: usize,
        name: &str,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Message>();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let mut w = io::BufWriter::with_capacity(DEFAULT_FRAGMENT + 64, writer);
                if let Err(e) = writer_loop(&rx, &mut w, fragment) {
                    // Diagnostics only; the reader side notices the closed stream.
                    let _ = e;
                }
            })?;
        Ok(Self { tx })
    }

    /// Queue a message; `false` if the writer has stopped (connection closed).
    pub fn send(&self, kind: Kind, id: u64, payload: Vec<u8>) -> bool {
        self.tx.send(Message { kind, id, payload }).is_ok()
    }
}

type Queues = HashMap<u64, (VecDeque<Message>, usize)>;

fn enqueue(m: Message, queues: &mut Queues, order: &mut VecDeque<u64>) {
    let id = m.id;
    let q = queues.entry(id).or_insert_with(|| (VecDeque::new(), 0));
    if q.0.is_empty() {
        order.push_back(id);
    }
    q.0.push_back(m);
}

/// Write messages round-robin across IDs, one fragment at a time; flush whenever the queue is drained.
fn writer_loop(
    rx: &mpsc::Receiver<Message>,
    w: &mut impl Write,
    fragment: usize,
) -> io::Result<()> {
    let fragment = fragment.clamp(1, MAX_FRAME - HEADER_LEN);
    // Per ID: queued messages (FIFO) and the write offset into the first one.
    let mut queues: Queues = HashMap::new();
    let mut order: VecDeque<u64> = VecDeque::new();
    loop {
        if order.is_empty() {
            w.flush()?;
            match rx.recv() {
                Ok(m) => enqueue(m, &mut queues, &mut order),
                Err(_) => return Ok(()),
            }
        }
        while let Ok(m) = rx.try_recv() {
            enqueue(m, &mut queues, &mut order);
        }
        let Some(id) = order.pop_front() else {
            continue;
        };
        let Some((q, off)) = queues.get_mut(&id) else {
            continue;
        };
        let Some(msg) = q.front() else {
            continue;
        };
        let end = (*off + fragment).min(msg.payload.len());
        let more = end < msg.payload.len();
        write_frame(w, msg.kind, more, id, &msg.payload[*off..end])?;
        if more {
            *off = end;
        } else {
            q.pop_front();
            *off = 0;
        }
        if q.is_empty() {
            queues.remove(&id);
        } else {
            order.push_back(id);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::io::Cursor;

    fn frames(bytes: &[u8]) -> Vec<Frame> {
        let mut c = Cursor::new(bytes);
        let mut out = Vec::new();
        loop {
            match read_frame(&mut c) {
                Ok(f) => out.push(f),
                Err(FrameError::Eof) => return out,
                Err(e) => panic!("{e}"),
            }
        }
    }

    #[test]
    fn frame_roundtrip_and_fragmentation() {
        let mut buf = Vec::new();
        let payload: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        write_message(&mut buf, Kind::Response, 7, &payload, 300).unwrap();
        write_message(&mut buf, Kind::Cancel, 8, &[], 300).unwrap();
        let fs = frames(&buf);
        assert_eq!(fs.len(), 5);
        assert!(fs[..3].iter().all(|f| f.more && f.id == 7));
        assert!(!fs[3].more && fs[3].payload.len() == 100);
        assert_eq!(fs[4].kind, Kind::Cancel);
        assert!(fs[4].payload.is_empty());

        let mut r = MessageReader::new(Cursor::new(buf), 4096);
        let m = r.read().unwrap();
        assert_eq!((m.kind, m.id, m.payload), (Kind::Response, 7, payload));
        assert_eq!(r.read().unwrap().kind, Kind::Cancel);
        assert!(matches!(r.read(), Err(FrameError::Eof)));
    }

    #[test]
    fn corrupt_frames_are_rejected() {
        // Length larger than MAX_FRAME: rejected before allocating.
        let mut b = ((MAX_FRAME + 1) as u32).to_le_bytes().to_vec();
        b.extend_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(matches!(
            read_frame(&mut Cursor::new(&b)),
            Err(FrameError::BadLength(_))
        ));
        // Length smaller than the header.
        let b = 3u32.to_le_bytes();
        assert!(matches!(
            read_frame(&mut Cursor::new(&b)),
            Err(FrameError::BadLength(3))
        ));
        // Unknown kind / unknown flags.
        let mut ok = Vec::new();
        write_frame(&mut ok, Kind::Item, false, 1, b"x").unwrap();
        let mut bad = ok.clone();
        bad[4] = 200;
        assert!(matches!(
            read_frame(&mut Cursor::new(&bad)),
            Err(FrameError::UnknownKind(200))
        ));
        let mut bad = ok.clone();
        bad[5] = 0x80;
        assert!(matches!(
            read_frame(&mut Cursor::new(&bad)),
            Err(FrameError::UnknownFlags(0x80))
        ));
        // Truncated inside the payload / header.
        for cut in 1..ok.len() {
            assert!(matches!(
                read_frame(&mut Cursor::new(&ok[..cut])),
                Err(FrameError::Io(_))
            ));
        }
    }

    #[test]
    fn reassembly_limit_and_kind_mismatch() {
        let mut buf = Vec::new();
        write_message(&mut buf, Kind::Request, 1, &[0u8; 500], 100).unwrap();
        let mut r = MessageReader::new(Cursor::new(buf), 499);
        assert!(matches!(
            r.read(),
            Err(FrameError::MessageTooLarge { id: 1, limit: 499 })
        ));

        let mut buf = Vec::new();
        write_frame(&mut buf, Kind::Request, true, 1, b"ab").unwrap();
        write_frame(&mut buf, Kind::Item, false, 1, b"cd").unwrap();
        let mut r = MessageReader::new(Cursor::new(buf), 100);
        assert!(matches!(r.read(), Err(FrameError::KindMismatch { id: 1 })));

        // Many half-finished messages: each below the limit, together above twice the limit.
        let mut buf = Vec::new();
        for id in 1..=3 {
            write_frame(&mut buf, Kind::Request, true, id, &[0u8; 80]).unwrap();
        }
        let mut r = MessageReader::new(Cursor::new(buf), 100);
        assert!(matches!(
            r.read(),
            Err(FrameError::MessageTooLarge { id: 3, limit: 200 })
        ));
        // Completed messages free their share again.
        let mut buf = Vec::new();
        for id in 1..=5 {
            write_frame(&mut buf, Kind::Request, true, id, &[0u8; 80]).unwrap();
            write_frame(&mut buf, Kind::Request, false, id, &[0u8; 10]).unwrap();
        }
        let mut r = MessageReader::new(Cursor::new(buf), 100);
        for id in 1..=5 {
            assert_eq!(r.read().unwrap().id, id);
        }
    }

    #[test]
    fn empty_fragments_with_new_ids_are_bounded() {
        // SB-02: empty `MORE` fragments cost no payload bytes, so only a count limit stops them.
        let mut buf = Vec::new();
        for id in 1..=10_000u64 {
            write_frame(&mut buf, Kind::Response, true, id, &[]).unwrap();
        }
        let mut r = MessageReader::new(Cursor::new(buf), 4096);
        match r.read() {
            Err(FrameError::TooManyPartial { id, limit }) => {
                assert_eq!(limit, MAX_PARTIAL);
                assert_eq!(id, MAX_PARTIAL as u64 + 1);
            }
            other => panic!("expected TooManyPartial, got {other:?}"),
        }
        assert_eq!(r.partial.len(), MAX_PARTIAL);
    }

    #[test]
    fn partial_limit_allows_exactly_max_and_frees_slots() {
        // MAX_PARTIAL open messages are fine; completing one frees its slot for a new ID.
        let mut buf = Vec::new();
        for id in 1..=MAX_PARTIAL as u64 {
            write_frame(&mut buf, Kind::Item, true, id, b"a").unwrap();
        }
        write_frame(&mut buf, Kind::Item, false, 1, b"b").unwrap();
        write_frame(&mut buf, Kind::Item, true, 100_000, b"c").unwrap();
        // Continuing an open message never counts as a new one.
        write_frame(&mut buf, Kind::Item, true, 2, b"d").unwrap();
        write_frame(&mut buf, Kind::Item, false, 100_000, b"e").unwrap();
        let mut r = MessageReader::new(Cursor::new(buf), 4096);
        let m = r.read().unwrap();
        assert_eq!((m.id, m.payload), (1, b"ab".to_vec()));
        let m = r.read().unwrap();
        assert_eq!((m.id, m.payload), (100_000, b"ce".to_vec()));
        assert!(matches!(r.read(), Err(FrameError::Eof)));
        assert_eq!(r.partial.len(), MAX_PARTIAL - 1);
    }

    #[test]
    fn magic_skips_foreign_output_up_to_limit() {
        let mut b = b"Welcome to host\r\n".to_vec();
        b.extend_from_slice(&HELPER_MAGIC);
        b.extend_from_slice(b"rest");
        let mut c = Cursor::new(b);
        read_magic(&mut c, &HELPER_MAGIC, 1024).unwrap();
        let mut rest = String::new();
        c.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "rest");
        // Without skip the magic must come first.
        let mut c = Cursor::new(b"x\0TNGRHLP".to_vec());
        assert!(matches!(
            read_magic(&mut c, &HELPER_MAGIC, 0),
            Err(FrameError::BadMagic)
        ));
        let mut c = Cursor::new(vec![b'y'; 100]);
        assert!(matches!(
            read_magic(&mut c, &HELPER_MAGIC, 50),
            Err(FrameError::BadMagic)
        ));
        let mut c = Cursor::new(Vec::new());
        assert!(matches!(
            read_magic(&mut c, &CLIENT_MAGIC, 0),
            Err(FrameError::Eof)
        ));
    }

    /// Collects written bytes in a shared buffer.
    #[derive(Clone, Default)]
    struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn writer_interleaves_ids_and_keeps_order_per_id() {
        let (tx, rx) = mpsc::channel();
        let big = vec![1u8; 1000];
        tx.send(Message {
            kind: Kind::Item,
            id: 1,
            payload: big.clone(),
        })
        .unwrap();
        tx.send(Message {
            kind: Kind::Response,
            id: 1,
            payload: b"end".to_vec(),
        })
        .unwrap();
        tx.send(Message {
            kind: Kind::Response,
            id: 2,
            payload: b"small".to_vec(),
        })
        .unwrap();
        drop(tx);
        let out = Shared::default();
        writer_loop(&rx, &mut out.clone(), 100).unwrap();
        let bytes = out.0.lock().unwrap().clone();
        let fs = frames(&bytes);
        // The small response of ID 2 is written right after the first fragment of ID 1.
        assert_eq!(fs[1].id, 2);
        let mut r = MessageReader::new(Cursor::new(bytes), 4096);
        let a = r.read().unwrap();
        assert_eq!(a.id, 2);
        let b = r.read().unwrap();
        assert_eq!((b.kind, b.payload.len()), (Kind::Item, 1000));
        let c = r.read().unwrap();
        assert_eq!((c.kind, c.payload), (Kind::Response, b"end".to_vec()));
    }

    #[test]
    fn outbox_thread_writes_and_stops() {
        let out = Shared::default();
        let ob = Outbox::spawn(out.clone(), 64, "test-writer").unwrap();
        assert!(ob.send(Kind::Item, 3, vec![9; 200]));
        drop(ob);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let bytes = out.0.lock().unwrap().clone();
            if let Ok(m) = MessageReader::new(Cursor::new(bytes), 1000).read() {
                assert_eq!(m.payload, vec![9; 200]);
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
