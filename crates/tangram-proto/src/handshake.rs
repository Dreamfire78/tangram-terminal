//! Client side of the handshake with a deadline and a readable diagnosis when no helper answers.
//!
//! The handshake runs on its own thread because a generic `Read` cannot time out. The caller waits at most
//! `ClientOptions::handshake_timeout`; then the transport is shut down (`TransportControl::shutdown`) or, without
//! control, the writer is dropped so the peer sees end of input. Whatever answered instead of the helper (a shell's
//! "command not found", a program echoing our input, an exit status) is turned into a `ConnectError` a person can
//! understand.

use crate::client::{ClientOptions, ConnectError};
use crate::frame::{
    self, CLIENT_MAGIC, FrameError, HELPER_MAGIC, Kind, MAX_FRAME, MAX_PREAMBLE_SKIP, MessageReader,
};
use crate::msg::{Hello, HelloKeepalive, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, Reject, Welcome};
use crate::wire::Wire;
use std::io::{BufReader, Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Default time the helper has to answer the handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a failed handshake waits for the transport's exit status (it may arrive just after end of output).
const EXIT_WAIT: Duration = Duration::from_millis(500);

/// Foreign output kept for the error message.
const SAMPLE_MAX: usize = 4 * 1024;

/// Characters of foreign output or stderr shown in an error.
const SHOWN_MAX: usize = 300;

/// Exit codes of POSIX shells for "command not found" (127) and "found but not executable" (126).
const EXIT_NOT_FOUND: u32 = 127;
const EXIT_NOT_EXECUTABLE: u32 = 126;

/// Control over the byte transport the helper runs on (SSH exec channel, child process), used when the
/// handshake fails or takes too long.
pub trait TransportControl: Send + Sync {
    /// Closes the transport in both directions; blocked reads and writes on it return soon after.
    fn shutdown(&self);
    /// How the remote program ended, waiting up to `wait` for it; `None` while it still runs or if unknown.
    fn exit(&self, wait: Duration) -> Option<TransportExit>;
}

/// How the program at the other end of the transport ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransportExit {
    /// Exit code (`None`: killed by a signal or closed without status).
    pub code: Option<u32>,
    /// What it wrote to stderr (possibly shortened by the transport).
    pub stderr: String,
}

/// Output seen before the helper's magic.
#[derive(Default)]
struct Preamble {
    sample: Vec<u8>,
    total: usize,
    /// Anything but whitespace (and the NUL of a magic) was seen.
    visible: bool,
    /// The peer sent our own magic back (an echo such as `cat`).
    echo: bool,
    window: [u8; 8],
}

impl Preamble {
    /// Records one byte; `false` stops reading (the peer echoes us).
    fn push(&mut self, b: u8) -> bool {
        if self.sample.len() < SAMPLE_MAX {
            self.sample.push(b);
        }
        self.total += 1;
        if !b.is_ascii_whitespace() && b != 0 {
            self.visible = true;
        }
        self.window.rotate_left(1);
        self.window[7] = b;
        if self.total >= 8 && self.window == CLIENT_MAGIC {
            self.echo = true;
            return false;
        }
        true
    }
}

fn lock(m: &Mutex<Preamble>) -> MutexGuard<'_, Preamble> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Result of the handshake thread: the reader positioned after `WELCOME` and the helper's data.
type Handshaken<R> = (MessageReader<BufReader<R>>, Welcome);

/// Runs the handshake with a deadline. On success returns the message reader, the writer and the welcome.
pub(crate) fn run<R, W>(
    reader: R,
    writer: W,
    opts: &ClientOptions,
    ctl: Option<&dyn TransportControl>,
) -> Result<(MessageReader<BufReader<R>>, W, Welcome), ConnectError>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let hello = Hello {
        min_version: MIN_PROTOCOL_VERSION,
        max_version: PROTOCOL_VERSION,
        client_version: opts.client_version.clone(),
        max_message: opts.max_message as u64,
        keepalive: opts.keepalive.map(|k| HelloKeepalive {
            interval: k.interval,
            idle_limit: k.helper_idle,
        }),
        accepts: opts.accepts.clone(),
    };
    let fragment = opts.fragment;
    let preamble = Arc::new(Mutex::new(Preamble::default()));
    let seen = preamble.clone();
    // Capacity 1: the thread never blocks on handing over, even when nobody waits any more.
    let (writer_tx, writer_rx) = mpsc::sync_channel::<W>(1);
    let (done_tx, done_rx) = mpsc::sync_channel::<Result<Handshaken<R>, ConnectError>>(1);
    std::thread::Builder::new()
        .name("tangram-proto-handshake".into())
        .spawn(move || {
            let mut writer = writer;
            let sent = writer
                .write_all(&CLIENT_MAGIC)
                .and_then(|()| {
                    frame::write_message(&mut writer, Kind::Hello, 0, &hello.to_bytes(), fragment)
                })
                .and_then(|()| writer.flush());
            let write_err = sent.err();
            if write_err.is_none() {
                // Hand the writer back before reading, so a deadline can drop it (end of input for the peer).
                let _ = writer_tx.send(writer);
            } else {
                drop(writer);
            }
            // Read even if writing failed: the peer may have answered and ended already (a rejecting helper, a
            // shell's "not found"); what it said is the better error.
            let res = match (read_welcome(reader, &seen), write_err) {
                (Ok(_), Some(e)) => Err(ConnectError::Frame(FrameError::Io(e))),
                (r, _) => r,
            };
            let _ = done_tx.send(res);
        })?;

    match done_rx.recv_timeout(opts.handshake_timeout) {
        Ok(Ok((messages, welcome))) => match writer_rx.try_recv() {
            Ok(w) => Ok((messages, w, welcome)),
            Err(_) => Err(ConnectError::Protocol("handshake writer lost".into())),
        },
        Ok(Err(e)) => {
            drop(writer_rx);
            Err(fail(e, &preamble, ctl))
        }
        Err(RecvTimeoutError::Timeout) => {
            if let Some(c) = ctl {
                c.shutdown();
            }
            // Drops the writer if it was handed over: the peer sees end of input and the thread ends with it.
            drop(writer_rx);
            let p = lock(&preamble);
            if p.visible {
                Err(ConnectError::Unexpected {
                    output: shown_output(&p),
                })
            } else {
                Err(ConnectError::Timeout(opts.handshake_timeout))
            }
        }
        Err(RecvTimeoutError::Disconnected) => {
            Err(ConnectError::Protocol("handshake thread ended".into()))
        }
    }
}

fn read_welcome<R: Read>(
    reader: R,
    preamble: &Mutex<Preamble>,
) -> Result<Handshaken<R>, ConnectError> {
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    frame::read_magic_with(&mut reader, &HELPER_MAGIC, MAX_PREAMBLE_SKIP, |b| {
        lock(preamble).push(b)
    })?;
    let mut messages = MessageReader::new(reader, MAX_FRAME);
    let first = messages.read()?;
    let welcome = match first.kind {
        Kind::Welcome => Welcome::from_bytes(&first.payload)
            .map_err(|e| ConnectError::Protocol(format!("malformed welcome: {e}")))?,
        Kind::Reject => {
            let r = Reject::from_bytes(&first.payload)
                .map_err(|e| ConnectError::Protocol(format!("malformed reject: {e}")))?;
            return Err(ConnectError::Rejected(r));
        }
        other => return Err(ConnectError::Protocol(format!("unexpected {other:?}"))),
    };
    Ok((messages, welcome))
}

/// Turns a failure before or during the handshake into the most helpful error, and closes the transport.
fn fail(
    e: ConnectError,
    preamble: &Mutex<Preamble>,
    ctl: Option<&dyn TransportControl>,
) -> ConnectError {
    // A helper answered (rejected, malformed): that is the message.
    let ConnectError::Frame(frame_err) = e else {
        if let Some(c) = ctl {
            c.shutdown();
        }
        return e;
    };
    let exit = ctl.and_then(|c| c.exit(EXIT_WAIT));
    if let Some(c) = ctl {
        c.shutdown();
    }
    let p = lock(preamble);
    classify(frame_err, &p, exit)
}

fn classify(e: FrameError, p: &Preamble, exit: Option<TransportExit>) -> ConnectError {
    if let Some(x) = &exit
        && looks_not_installed(x)
    {
        return ConnectError::NotInstalled {
            detail: shown(x.stderr.as_bytes()),
        };
    }
    if p.echo || p.visible || matches!(e, FrameError::BadMagic) {
        return ConnectError::Unexpected {
            output: shown_output(p),
        };
    }
    match (e, exit) {
        (FrameError::Eof, Some(x)) => ConnectError::Exited {
            code: x.code,
            stderr: shown(x.stderr.as_bytes()),
        },
        (e, _) => ConnectError::Frame(e),
    }
}

fn looks_not_installed(x: &TransportExit) -> bool {
    match x.code {
        Some(EXIT_NOT_FOUND | EXIT_NOT_EXECUTABLE) => true,
        // Shells without the POSIX codes (csh: "Command not found.", exit 1).
        Some(c) if c != 0 => {
            let s = x.stderr.to_ascii_lowercase();
            s.contains("not found") || s.contains("no such file")
        }
        _ => false,
    }
}

fn shown_output(p: &Preamble) -> String {
    if p.echo {
        return "(echo of the client's own handshake)".into();
    }
    let mut s = shown(&p.sample);
    if p.total > p.sample.len() && !s.ends_with('…') {
        s.push('…');
    }
    s
}

/// Foreign output as one short, printable line: lossy UTF-8, control characters dropped, whitespace runs
/// collapsed, at most `SHOWN_MAX` characters.
pub fn sanitize_output(bytes: &[u8]) -> String {
    shown(bytes)
}

fn shown(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut count = 0usize;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() {
            continue;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        if count >= SHOWN_MAX {
            out.push('…');
            break;
        }
        out.push(c);
        count += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::client::HandshakeFault;

    fn pre(bytes: &[u8]) -> Preamble {
        let mut p = Preamble::default();
        for &b in bytes {
            if !p.push(b) {
                break;
            }
        }
        p
    }

    fn exit(code: Option<u32>, stderr: &str) -> Option<TransportExit> {
        Some(TransportExit {
            code,
            stderr: stderr.into(),
        })
    }

    #[test]
    fn not_installed_by_exit_code_or_text() {
        for (code, err) in [
            (Some(127), "sh: 1: tangram-helper: not found"),
            (Some(126), "permission denied"),
            (Some(1), "tangram-helper: Command not found."),
            (Some(2), "/x/tangram-helper: No such file or directory"),
        ] {
            let e = classify(FrameError::Eof, &pre(b""), exit(code, err));
            assert!(
                matches!(&e, ConnectError::NotInstalled { detail } if detail == err),
                "{code:?}: {e:?}"
            );
        }
        // Login-script text on stdout does not hide "not installed".
        let e = classify(
            FrameError::Eof,
            &pre(b"Welcome!\n"),
            exit(Some(127), "nope"),
        );
        assert!(matches!(e, ConnectError::NotInstalled { .. }), "{e:?}");
    }

    #[test]
    fn foreign_output_is_unexpected() {
        let e = classify(
            FrameError::Eof,
            &pre(b"hello\x1b[31m world\r\n"),
            exit(Some(0), ""),
        );
        assert!(
            matches!(&e, ConnectError::Unexpected { output } if output == "hello[31m world"),
            "{e:?}"
        );
        let e = classify(FrameError::BadMagic, &pre(&[b'x'; 5000]), None);
        let ConnectError::Unexpected { output } = e else {
            panic!("{e:?}")
        };
        assert!(output.ends_with('…') && output.chars().count() <= SHOWN_MAX + 1);
    }

    #[test]
    fn echo_is_detected() {
        let mut bytes = b"  ".to_vec();
        bytes.extend_from_slice(&CLIENT_MAGIC);
        bytes.extend_from_slice(b"rest");
        let p = pre(&bytes);
        assert!(p.echo);
        assert_eq!(p.total, 10, "stops right after the magic");
        let e = classify(FrameError::BadMagic, &p, None);
        assert!(
            matches!(&e, ConnectError::Unexpected { output } if output.contains("echo")),
            "{e:?}"
        );
    }

    #[test]
    fn silent_end_reports_exit_status() {
        let e = classify(FrameError::Eof, &pre(b"\n"), exit(Some(3), "boom\n"));
        assert!(
            matches!(&e, ConnectError::Exited { code: Some(3), stderr } if stderr == "boom"),
            "{e:?}"
        );
        let e = classify(FrameError::Eof, &pre(b""), None);
        assert!(matches!(e, ConnectError::Frame(FrameError::Eof)), "{e:?}");
    }

    #[test]
    fn sanitize_collapses_and_limits() {
        assert_eq!(sanitize_output(b"  a \t\n b\x07c  "), "a bc");
        assert_eq!(sanitize_output(&[0xff, b'x']), "\u{fffd}x");
        assert_eq!(sanitize_output(b""), "");
    }

    // ---- scripted fakes on pipes ------------------------------------------------------------------------

    use crate::client::Connection;
    use std::io::{PipeReader, PipeWriter};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    /// Transport control of a fake: `shutdown` closes the fake's end of the client's input.
    struct FakeCtl {
        to_client: Mutex<Option<PipeWriter>>,
        shut: AtomicBool,
        exit: Option<TransportExit>,
    }

    impl TransportControl for FakeCtl {
        fn shutdown(&self) {
            self.shut.store(true, Ordering::SeqCst);
            self.to_client
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
        }
        fn exit(&self, _wait: Duration) -> Option<TransportExit> {
            self.exit.clone()
        }
    }

    struct Pipes {
        c_read: PipeReader,
        c_write: PipeWriter,
        f_read: PipeReader,
        f_write: PipeWriter,
    }

    fn pipes() -> Pipes {
        let (c_read, f_write) = std::io::pipe().unwrap();
        let (f_read, c_write) = std::io::pipe().unwrap();
        Pipes {
            c_read,
            c_write,
            f_read,
            f_write,
        }
    }

    fn opts(timeout_ms: u64) -> ClientOptions {
        ClientOptions {
            handshake_timeout: Duration::from_millis(timeout_ms),
            ..ClientOptions::default()
        }
    }

    #[test]
    fn silent_peer_times_out_and_transport_is_shut_down() {
        let p = pipes();
        // The peer reads our hello and never answers.
        let mut f_read = p.f_read;
        let reader = std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = f_read.read_to_end(&mut sink);
            sink.len()
        });
        let ctl = FakeCtl {
            to_client: Mutex::new(Some(p.f_write)),
            shut: AtomicBool::new(false),
            exit: None,
        };
        let t0 = Instant::now();
        let e = Connection::connect_with(p.c_read, p.c_write, opts(300), &ctl).unwrap_err();
        let took = t0.elapsed();
        assert!(matches!(e, ConnectError::Timeout(_)), "{e:?}");
        assert!(
            matches!(e.fault(), HandshakeFault::Timeout { secs: 1 }),
            "{e:?}"
        );
        assert!(took >= Duration::from_millis(300) && took < Duration::from_secs(3));
        assert!(ctl.shut.load(Ordering::SeqCst));
        // Our writer was dropped: the peer saw end of input after the hello.
        assert!(reader.join().unwrap() > CLIENT_MAGIC.len());
    }

    #[test]
    fn silent_peer_without_control_times_out() {
        let p = pipes();
        let mut f_read = p.f_read;
        let reader = std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = f_read.read_to_end(&mut sink);
        });
        let t0 = Instant::now();
        let e = Connection::connect(p.c_read, p.c_write, opts(200)).unwrap_err();
        assert!(matches!(e, ConnectError::Timeout(_)), "{e:?}");
        assert!(t0.elapsed() < Duration::from_secs(3));
        // The writer is dropped on the deadline, so the peer ends; then the handshake thread ends too.
        reader.join().unwrap();
        drop(p.f_write);
    }

    #[test]
    fn shell_error_is_reported_at_once() {
        let mut p = pipes();
        p.f_write
            .write_all(b"bash: tangram-helper: command not found\n")
            .unwrap();
        drop(p.f_write);
        let t0 = Instant::now();
        // Without exit status: the text is an unexpected answer.
        let e = Connection::connect(p.c_read, p.c_write, opts(5000)).unwrap_err();
        assert!(t0.elapsed() < Duration::from_secs(2), "must not wait");
        match &e {
            ConnectError::Unexpected { output } => {
                assert_eq!(output, "bash: tangram-helper: command not found")
            }
            e => panic!("{e:?}"),
        }
        assert_eq!(
            e.fault(),
            HandshakeFault::Unexpected {
                output: "bash: tangram-helper: command not found".into()
            }
        );
    }

    #[test]
    fn answer_is_read_even_if_writing_fails() {
        let p = pipes();
        // The peer answered with REJECT and is gone before our hello is written.
        let mut f_write = p.f_write;
        f_write.write_all(&HELPER_MAGIC).unwrap();
        let rej = Reject {
            min_version: 7,
            max_version: 9,
            helper_version: "9.0".into(),
            message: "too old".into(),
        };
        frame::write_message(&mut f_write, Kind::Reject, 0, &rej.to_bytes(), 1 << 16).unwrap();
        drop(f_write);
        drop(p.f_read);
        let e = Connection::connect(p.c_read, p.c_write, opts(5000)).unwrap_err();
        assert!(
            matches!(&e, ConnectError::Rejected(r) if r.max_version == 9),
            "{e:?}"
        );
    }

    #[test]
    fn exit_status_127_means_not_installed() {
        let p = pipes();
        let ctl = FakeCtl {
            to_client: Mutex::new(None),
            shut: AtomicBool::new(false),
            exit: Some(TransportExit {
                code: Some(127),
                stderr: "sh: 1: /home/u/.tangram/bin/tangram-helper: not found\n".into(),
            }),
        };
        drop(p.f_write);
        let t0 = Instant::now();
        let e = Connection::connect_with(p.c_read, p.c_write, opts(5000), &ctl).unwrap_err();
        assert!(t0.elapsed() < Duration::from_secs(2), "must not wait");
        match &e {
            ConnectError::NotInstalled { detail } => assert!(detail.ends_with(": not found")),
            e => panic!("{e:?}"),
        }
        assert!(
            matches!(e.fault(), HandshakeFault::NotInstalled { .. }),
            "{e:?}"
        );
        assert!(ctl.shut.load(Ordering::SeqCst));
    }

    #[test]
    fn echoing_peer_is_unexpected_without_waiting() {
        let p = pipes();
        // `cat`: everything we write comes back.
        let (mut f_read, mut f_write) = (p.f_read, p.f_write);
        let echo = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = f_read.read(&mut buf) {
                if n == 0 || f_write.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        });
        let t0 = Instant::now();
        let e = Connection::connect(p.c_read, p.c_write, opts(5000)).unwrap_err();
        assert!(t0.elapsed() < Duration::from_secs(2), "must not wait");
        assert!(
            matches!(&e, ConnectError::Unexpected { output } if output.contains("echo")),
            "{e:?}"
        );
        echo.join().unwrap();
    }

    #[test]
    fn text_then_silence_is_unexpected_at_the_deadline() {
        let mut p = pipes();
        p.f_write.write_all(b"Last login: yesterday\n").unwrap();
        let ctl = FakeCtl {
            to_client: Mutex::new(Some(p.f_write)),
            shut: AtomicBool::new(false),
            exit: None,
        };
        let e = Connection::connect_with(p.c_read, p.c_write, opts(300), &ctl).unwrap_err();
        assert!(
            matches!(&e, ConnectError::Unexpected { output } if output == "Last login: yesterday"),
            "{e:?}"
        );
        drop(p.f_read);
    }

    #[test]
    fn exit_without_output_reports_code_and_stderr() {
        let p = pipes();
        drop(p.f_write);
        let ctl = FakeCtl {
            to_client: Mutex::new(None),
            shut: AtomicBool::new(false),
            exit: Some(TransportExit {
                code: Some(3),
                stderr: "x\n".into(),
            }),
        };
        let e = Connection::connect_with(p.c_read, p.c_write, opts(5000), &ctl).unwrap_err();
        assert!(
            matches!(&e, ConnectError::Exited { code: Some(3), stderr } if stderr == "x"),
            "{e:?}"
        );
        assert_eq!(
            e.fault(),
            HandshakeFault::Exited {
                code: Some(3),
                stderr: "x".into()
            }
        );
        drop(p.f_read);
    }
}
