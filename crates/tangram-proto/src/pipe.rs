//! Output streams of `tt view`: `befehl | tt view` (the `tt` process forwards its standard input) and
//! `tt view -- befehl …` (`tt` starts the command and forwards its standard output and standard error apart).
//!
//! ```text
//!   tt (client)  ──frames──▶  receiver (the program: local pipe/socket; the helper: its `tt` socket)
//!     Data{Out|Err}, …, End  ◀── Ack after End (or the connection closes: the view was closed)
//! ```
//!
//! * Only the `tt` process runs anything (the command the user typed in his own shell). Program and helper only
//!   carry bytes; no message asks them to run something.
//! * One frame: `u32` length (little endian, counts tag and payload) | `u8` tag | payload. The same frames go over
//!   the local named pipe (one frame per pipe message), the local Unix socket and the helper's `tt` socket.
//!   Unknown tags are skipped (newer senders), a length above [`MAX_FRAME`] is a broken stream.
//! * Flow control is the transport's: the receiver reads only as fast as it can pass the data on, so a full pipe
//!   or socket buffer stops the `tt` process, and with it the command (it blocks writing its output).
//! * [`forward`] is the client's loop (both programs use it): read, frame, send; the end with the exit status.

use std::io::{self, Read};
use std::process::Child;
use std::sync::mpsc;

use crate::wire::{DecodeResult, Decoder, Encoder};

/// Most bytes of one data frame.
pub const MAX_CHUNK: usize = 32 * 1024;
/// Largest frame (tag and payload) a receiver accepts.
pub const MAX_FRAME: usize = MAX_CHUNK + 64;
/// Longest title of a stream (the command line as typed, bytes); longer ones are cut by the sender.
pub const MAX_TITLE: usize = 1024;

/// Where a piece of output came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Standard output (also all of `befehl | tt view`).
    Out,
    /// Standard error (only `tt view -- befehl`).
    Err,
}

impl Channel {
    /// The byte that stands for the channel on the wire.
    pub fn code(self) -> u8 {
        match self {
            Channel::Out => 1,
            Channel::Err => 2,
        }
    }

    /// The channel for a byte; `None` if it is unknown.
    pub fn from_code(c: u8) -> Option<Self> {
        match c {
            1 => Some(Channel::Out),
            2 => Some(Channel::Err),
            _ => None,
        }
    }
}

/// What kind of stream `tt` sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamKind {
    /// `befehl | tt view`: standard input of `tt`, no exit status.
    Pipe,
    /// `tt view -- befehl …`: standard output and standard error of the command, then its exit status.
    Command,
}

impl StreamKind {
    /// The byte that stands for the kind on the wire.
    pub fn code(self) -> u8 {
        match self {
            StreamKind::Pipe => 1,
            StreamKind::Command => 2,
        }
    }

    /// The kind for a byte; `None` if it is unknown.
    pub fn from_code(c: u8) -> Option<Self> {
        match c {
            1 => Some(StreamKind::Pipe),
            2 => Some(StreamKind::Command),
            _ => None,
        }
    }
}

/// How a stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamEnd {
    /// The input ended (`befehl | tt view`).
    Eof,
    /// The command ended with this exit code.
    Exit(i32),
    /// The command was ended by this signal (Unix).
    Signal(i32),
    /// The sender went away without an end (`tt` was interrupted, the connection broke).
    Lost,
}

impl StreamEnd {
    /// Wire form: `u8` tag (0 end of input, 1 exit code, 2 signal, 3 lost) and the number. An unknown tag (a newer
    /// sender) reads as [`StreamEnd::Lost`]: the stream did end, only how is unknown.
    pub fn encode(&self, e: &mut Encoder) {
        match self {
            StreamEnd::Eof => e.u8(0),
            StreamEnd::Exit(c) => {
                e.u8(1);
                e.i32(*c);
            }
            StreamEnd::Signal(s) => {
                e.u8(2);
                e.i32(*s);
            }
            StreamEnd::Lost => e.u8(3),
        }
    }

    /// Reads a stream end written by [`StreamEnd::encode`].
    pub fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => StreamEnd::Eof,
            1 => StreamEnd::Exit(d.i32()?),
            2 => StreamEnd::Signal(d.i32()?),
            _ => StreamEnd::Lost,
        })
    }

    /// The exit code `tt` itself ends with: the command's, `128 + signal` like a shell, 0 for a pipe, 1 if lost.
    pub fn exit_code(self) -> i32 {
        match self {
            StreamEnd::Eof => 0,
            StreamEnd::Exit(c) => c,
            StreamEnd::Signal(s) => 128 + s,
            StreamEnd::Lost => 1,
        }
    }
}

/// One frame of a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// Output (at most [`MAX_CHUNK`] bytes, raw: the receiver decodes lines).
    Data {
        /// Standard output or standard error.
        channel: Channel,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// The last frame of the sender.
    End(StreamEnd),
    /// Receiver → sender: the end was received; the sender may exit.
    Ack,
    /// A tag of a newer sender (skipped).
    Unknown(u8),
}

mod tag {
    pub const OUT: u8 = 1;
    pub const ERR: u8 = 2;
    pub const END: u8 = 3;
    pub const ACK: u8 = 4;
}

impl Frame {
    /// The frame with its length in front.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        match self {
            Frame::Data { channel, bytes } => {
                e.u8(match channel {
                    Channel::Out => tag::OUT,
                    Channel::Err => tag::ERR,
                });
                let mut v = e.into_bytes();
                v.extend_from_slice(bytes);
                return with_len(v);
            }
            Frame::End(end) => {
                e.u8(tag::END);
                end.encode(&mut e);
            }
            Frame::Ack => e.u8(tag::ACK),
            Frame::Unknown(t) => e.u8(*t),
        }
        with_len(e.into_bytes())
    }

    fn from_body(body: &[u8]) -> DecodeResult<Self> {
        let mut d = Decoder::new(body);
        Ok(match d.u8()? {
            t @ (tag::OUT | tag::ERR) => Frame::Data {
                channel: if t == tag::OUT {
                    Channel::Out
                } else {
                    Channel::Err
                },
                bytes: body[1..].to_vec(),
            },
            tag::END => Frame::End(StreamEnd::decode(&mut d)?),
            tag::ACK => Frame::Ack,
            t => Frame::Unknown(t),
        })
    }
}

fn with_len(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    // Bodies are at most MAX_FRAME bytes, far below u32::MAX.
    out.extend_from_slice(&u32::try_from(body.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// A stream that cannot be read as frames any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadFrame(pub String);

impl std::fmt::Display for BadFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bad stream frame: {}", self.0)
    }
}

/// Collects bytes as they arrive (in any pieces) and hands out whole frames.
#[derive(Debug, Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    /// An empty reader.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes that arrived.
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Bytes not yet part of a whole frame.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }

    /// The next whole frame, `None` if more bytes are needed.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, BadFrame> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(BadFrame(format!("length {len}")));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let frame = Frame::from_body(&self.buf[4..4 + len]).map_err(|e| BadFrame(e.to_string()));
        self.buf.drain(..4 + len);
        frame.map(Some)
    }
}

/// Reads frames from `r` (blocking) until one is whole; `Ok(None)` at the end of the input.
pub fn read_frame(r: &mut impl Read, fr: &mut FrameReader) -> io::Result<Option<Frame>> {
    let mut buf = [0u8; 8 * 1024];
    loop {
        if let Some(f) = fr
            .next_frame()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
        {
            return Ok(Some(f));
        }
        let n = match r.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Ok(None);
        }
        fr.push(&buf[..n]);
    }
}

/// The title of a command stream: the arguments joined by spaces (quoted where they contain spaces), cut to
/// [`MAX_TITLE`] bytes on a character boundary; control characters become spaces.
pub fn command_title(args: &[String]) -> String {
    let mut s = String::new();
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        if a.is_empty() || a.contains(char::is_whitespace) {
            s.push('"');
            s.push_str(a);
            s.push('"');
        } else {
            s.push_str(a);
        }
    }
    clean_title(&s)
}

/// A title as the receiver shows it: control characters as spaces, at most [`MAX_TITLE`] bytes.
pub fn clean_title(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if out.len() > MAX_TITLE {
        let mut i = MAX_TITLE;
        while !out.is_char_boundary(i) {
            i -= 1;
        }
        out.truncate(i);
    }
    out
}

/// Sends `input` (standard input of `tt`) as `Out` frames until it ends; the end is [`StreamEnd::Eof`].
/// `send` fails when the receiver is gone (the view was closed): that error is returned.
pub fn forward_input(
    input: &mut dyn Read,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<StreamEnd> {
    let mut buf = vec![0u8; MAX_CHUNK];
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => return Ok(StreamEnd::Eof),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            // A broken input (e.g. the writing end of a pipe failed) ends the stream like its end.
            Err(_) => return Ok(StreamEnd::Eof),
        };
        send(&Frame::Data {
            channel: Channel::Out,
            bytes: buf[..n].to_vec(),
        })?;
    }
}

/// Sends standard output and standard error of `child` (both piped) as frames as they come, then waits for it.
/// The end is its exit status. `send` fails when the receiver is gone: that error is returned at once (the
/// caller ends the command; this function does not wait for it then).
pub fn forward_child(
    child: &mut Child,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<StreamEnd> {
    let (tx, rx) = mpsc::sync_channel::<Option<(Channel, Vec<u8>)>>(4);
    let mut readers = 0;
    if let Some(out) = child.stdout.take() {
        spawn_reader(out, Channel::Out, tx.clone())?;
        readers += 1;
    }
    if let Some(err) = child.stderr.take() {
        spawn_reader(err, Channel::Err, tx.clone())?;
        readers += 1;
    }
    drop(tx);
    while readers > 0 {
        match rx.recv() {
            Ok(Some((channel, bytes))) => send(&Frame::Data { channel, bytes })?,
            Ok(None) => readers -= 1,
            Err(_) => break,
        }
    }
    let status = child.wait()?;
    Ok(end_of(status))
}

fn spawn_reader(
    mut r: impl Read + Send + 'static,
    channel: Channel,
    tx: mpsc::SyncSender<Option<(Channel, Vec<u8>)>>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("tt-read".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut buf = vec![0u8; MAX_CHUNK];
            loop {
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(Some((channel, buf[..n].to_vec()))).is_err() {
                            return;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = tx.send(None);
        })
        .map(|_| ())
}

fn end_of(status: std::process::ExitStatus) -> StreamEnd {
    if let Some(c) = status.code() {
        return StreamEnd::Exit(c);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(s) = status.signal() {
            return StreamEnd::Signal(s);
        }
    }
    StreamEnd::Lost
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn all_frames(bytes: &[u8], piece: usize) -> Vec<Frame> {
        let mut r = FrameReader::new();
        let mut out = Vec::new();
        for c in bytes.chunks(piece.max(1)) {
            r.push(c);
            while let Some(f) = r.next_frame().unwrap() {
                out.push(f);
            }
        }
        assert_eq!(r.pending(), 0);
        out
    }

    #[test]
    fn frames_roundtrip_in_any_pieces() {
        let frames = vec![
            Frame::Data {
                channel: Channel::Out,
                bytes: b"a\nb".to_vec(),
            },
            Frame::Data {
                channel: Channel::Err,
                bytes: vec![0xff, 0, 0xe4],
            },
            Frame::Data {
                channel: Channel::Out,
                bytes: vec![b'x'; MAX_CHUNK],
            },
            Frame::End(StreamEnd::Exit(-3)),
            Frame::End(StreamEnd::Signal(9)),
            Frame::End(StreamEnd::Eof),
            Frame::End(StreamEnd::Lost),
            Frame::Ack,
        ];
        let bytes: Vec<u8> = frames.iter().flat_map(Frame::to_bytes).collect();
        for piece in [1, 3, 7, 4096, bytes.len()] {
            assert_eq!(all_frames(&bytes, piece), frames, "pieces of {piece}");
        }
    }

    #[test]
    fn unknown_tags_and_ends_are_tolerated_but_huge_lengths_are_not() {
        let mut odd = with_len(vec![77, 1, 2, 3]);
        odd.extend(with_len(vec![tag::END, 42]));
        assert_eq!(
            all_frames(&odd, 2),
            vec![Frame::Unknown(77), Frame::End(StreamEnd::Lost)]
        );
        let mut r = FrameReader::new();
        r.push(&(MAX_FRAME as u32 + 1).to_le_bytes());
        assert!(r.next_frame().is_err());
        let mut r = FrameReader::new();
        r.push(&0u32.to_le_bytes());
        assert!(r.next_frame().is_err());
    }

    #[test]
    fn exit_codes_follow_the_shell() {
        assert_eq!(StreamEnd::Exit(3).exit_code(), 3);
        assert_eq!(StreamEnd::Signal(15).exit_code(), 143);
        assert_eq!(StreamEnd::Eof.exit_code(), 0);
        assert_eq!(StreamEnd::Lost.exit_code(), 1);
    }

    #[test]
    fn titles_are_cleaned_and_cut() {
        assert_eq!(
            command_title(&["sh".into(), "-c".into(), "echo a; echo b".into()]),
            "sh -c \"echo a; echo b\""
        );
        assert_eq!(clean_title("a\u{1b}[2Jb\n"), "a [2Jb ");
        let long = "ä".repeat(MAX_TITLE);
        let t = clean_title(&long);
        assert!(t.len() <= MAX_TITLE && t.chars().all(|c| c == 'ä'));
    }

    #[test]
    fn input_is_forwarded_in_chunks_until_its_end() {
        let data = vec![b'z'; MAX_CHUNK * 2 + 5];
        let mut got = Vec::new();
        let end = forward_input(&mut &data[..], &mut |f| {
            if let Frame::Data { channel, bytes } = f {
                assert_eq!(*channel, Channel::Out);
                assert!(bytes.len() <= MAX_CHUNK);
                got.extend_from_slice(bytes);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(end, StreamEnd::Eof);
        assert_eq!(got, data);
        // The receiver went away: the error comes back at once.
        let r = forward_input(&mut &data[..], &mut |_| {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        });
        assert!(r.is_err());
    }

    #[test]
    fn a_child_sends_both_channels_and_its_exit_code() {
        let mut cmd = if cfg!(windows) {
            let mut c = std::process::Command::new("cmd");
            c.args(["/c", "echo a& echo b 1>&2& exit 3"]);
            c
        } else {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", "echo a; echo b >&2; exit 3"]);
            c
        };
        let mut child = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let end = forward_child(&mut child, &mut |f| {
            match f {
                Frame::Data {
                    channel: Channel::Out,
                    bytes,
                } => out.extend_from_slice(bytes),
                Frame::Data {
                    channel: Channel::Err,
                    bytes,
                } => err.extend_from_slice(bytes),
                _ => {}
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(end, StreamEnd::Exit(3));
        assert_eq!(String::from_utf8_lossy(&out).trim(), "a");
        assert_eq!(String::from_utf8_lossy(&err).trim(), "b");
    }
}
