//! The pipe protocol between Tangram and its admin helper and the helper's command line. Platform
//! independent, so it is tested everywhere.
//!
//! A message is `[kind: u8][length: u32 LE][payload]`, the payload at most [`MAX_PAYLOAD`] bytes. Anything unknown,
//! too long or out of order ends the connection (the callers treat every [`ProtoError`] as the end).

use std::fmt;

use zeroize::Zeroizing;

/// Version of the protocol (in `HELLO`). Tangram and its helper are the same file, so they always match; a
/// mismatch means a foreign program.
pub const VERSION: u16 = 1;
/// The hidden command line switch of the helper mode.
pub const HOST_ARG: &str = "--admin-host";
/// Largest payload of one message.
pub const MAX_PAYLOAD: usize = 1 << 20;
/// Bytes of the message header.
pub const HEADER_LEN: usize = 5;
/// Largest output chunk the helper sends in one message.
pub const OUTPUT_CHUNK: usize = 64 * 1024;
/// Longest reason in `FAILED`.
const MAX_REASON: usize = 4096;
/// Limits of `START`.
const MAX_ARGS: usize = 1024;
const MAX_ENV: usize = 4096;

/// Exit codes of the helper process (never shown to the user directly; the block reports what Tangram saw).
pub mod exit {
    /// The shell ended or Tangram closed the session.
    pub const OK: i32 = 0;
    /// The command line is not exactly `--admin-host <id> <pid> <secret>`.
    pub const USAGE: i32 = 2;
    /// The pipe could not be opened.
    pub const CONNECT: i32 = 3;
    /// The server is not the process that started the helper (PID or program file differ).
    pub const SERVER: i32 = 4;
    /// The handshake failed (wrong secret, wrong message, time limit).
    pub const HANDSHAKE: i32 = 5;
    /// The shell could not be started.
    pub const SHELL: i32 = 6;
}

const HELLO: u8 = 0x01;
const STARTED: u8 = 0x02;
const OUTPUT: u8 = 0x03;
const EXIT: u8 = 0x04;
const FAILED: u8 = 0x05;
const WELCOME: u8 = 0x81;
const START: u8 = 0x82;
const INPUT: u8 = 0x83;
const RESIZE: u8 = 0x84;
const KILL: u8 = 0x85;

/// Why a message or a command line was refused. `Display` is English (logs only, never with the secret).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtoError {
    /// The header announced more than [`MAX_PAYLOAD`] bytes.
    TooLong(usize),
    /// A kind this side does not accept.
    UnknownKind(u8),
    /// The payload does not have the form of its kind.
    Malformed(&'static str),
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtoError::TooLong(n) => write!(f, "message of {n} bytes is too long"),
            ProtoError::UnknownKind(k) => write!(f, "unknown message kind 0x{k:02x}"),
            ProtoError::Malformed(what) => write!(f, "malformed message: {what}"),
        }
    }
}

impl std::error::Error for ProtoError {}

// ----- secret and pipe id -------------------------------------------------------------------------

/// The one-time secret of a helper start: 32 random bytes, hex on the command line. Its `Debug` hides the value
/// and its memory is cleared when it is dropped.
#[derive(Clone)]
pub struct Secret(Zeroizing<[u8; 32]>);

impl Secret {
    /// A fresh secret from the system's random source.
    pub fn random() -> Result<Self, getrandom::Error> {
        let mut b = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut b[..])?;
        Ok(Self(b))
    }

    /// From 64 lowercase hex characters.
    pub fn from_hex(s: &str) -> Option<Self> {
        let mut b = Zeroizing::new([0u8; 32]);
        decode_lower_hex(s, &mut b[..])?;
        Some(Self(b))
    }

    /// 64 lowercase hex characters (cleared when dropped).
    pub fn to_hex(&self) -> Zeroizing<String> {
        // Written straight into the buffer that is wiped, with room reserved up front (no copy left behind).
        let mut s = Zeroizing::new(String::with_capacity(self.0.len() * 2));
        tangram_base::hex::encode_into(&mut s, &self.0[..]);
        s
    }

    /// Compares in constant time (no early exit on the first differing byte).
    pub fn matches(&self, other: &Secret) -> bool {
        let mut diff = 0u8;
        for (a, b) in self.0.iter().zip(other.0.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The random part of the pipe name (16 bytes, 32 hex characters).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipeId([u8; 16]);

impl PipeId {
    /// A fresh id from the system's random source.
    pub fn random() -> Result<Self, getrandom::Error> {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b)?;
        Ok(Self(b))
    }

    /// From 32 lowercase hex characters.
    pub fn from_hex(s: &str) -> Option<Self> {
        let mut b = [0u8; 16];
        decode_lower_hex(s, &mut b)?;
        Some(Self(b))
    }

    /// 32 lowercase hex characters.
    pub fn to_hex(&self) -> String {
        tangram_base::hex::encode(&self.0)
    }

    /// The local pipe `\\.\pipe\tangram-admin-<hex>`: the helper builds the name itself, it never takes a path.
    pub fn pipe_name(&self) -> String {
        format!(r"\\.\pipe\tangram-admin-{}", self.to_hex())
    }
}

/// Lower-case hex of exactly `out.len()` bytes. The command line of the elevated helper is strict: one spelling
/// only, so upper-case digits are refused.
fn decode_lower_hex(s: &str, out: &mut [u8]) -> Option<()> {
    if s.bytes().any(|c| c.is_ascii_uppercase()) {
        return None;
    }
    tangram_base::hex::decode_into(s, out)
}

// ----- command line ---------------------------------------------------------------------------------

/// The helper's command line: `--admin-host <pipe id> <pid of Tangram> <secret>`, nothing else.
#[derive(Debug, Clone)]
pub struct HostArgs {
    /// Name of the pipe the helper connects to.
    pub id: PipeId,
    /// The process that started the helper and must be the pipe's server.
    pub parent: u32,
    /// Secret of the start, sent back in `Hello`; it proves that the helper belongs to this start.
    pub secret: Secret,
}

impl HostArgs {
    /// Parses the arguments **after** [`HOST_ARG`]: exactly three, in their strict form (lowercase hex, a decimal
    /// PID without sign or leading zero). Anything else is refused.
    pub fn parse(args: &[String]) -> Option<Self> {
        let [id, pid, secret] = args else {
            return None;
        };
        let parent = parse_pid(pid)?;
        Some(Self {
            id: PipeId::from_hex(id)?,
            parent,
            secret: Secret::from_hex(secret)?,
        })
    }

    /// The parameters for the helper (after the program), with the secret; cleared when dropped. Only hex digits
    /// and spaces: no quoting needed.
    pub fn parameters(&self) -> Zeroizing<String> {
        let secret = self.secret.to_hex();
        Zeroizing::new(format!(
            "{HOST_ARG} {} {} {}",
            self.id.to_hex(),
            self.parent,
            secret.as_str()
        ))
    }
}

fn parse_pid(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 10 || !s.bytes().all(|c| c.is_ascii_digit()) || s.starts_with('0')
    {
        return None;
    }
    s.parse().ok().filter(|p| *p != 0)
}

// ----- messages -------------------------------------------------------------------------------------

/// What the helper should start: a shell profile's command with the block's folder, extra environment and size.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartSpec {
    /// Program to run (name in PATH or full path).
    pub program: String,
    /// Arguments of the program.
    pub args: Vec<String>,
    /// The folder to start in; if the start fails there, [`StartSpec::alt_cwd`] is tried (an elevated session
    /// often does not see the user's network drives).
    pub cwd: Option<String>,
    /// Folder to try if the start in `cwd` fails.
    pub alt_cwd: Option<String>,
    /// Variables added to the helper's own environment (profile, shell integration).
    pub env: Vec<(String, String)>,
    /// Terminal height in character rows.
    pub rows: u16,
    /// Terminal width in character columns.
    pub cols: u16,
}

/// Messages from Tangram to the helper.
#[derive(Debug, Clone)]
pub enum ToHost {
    /// The answer to `HELLO`: the same secret.
    Welcome(Secret),
    /// Starts the shell.
    Start(StartSpec),
    /// Bytes typed into the shell.
    Input(Vec<u8>),
    /// The terminal changed its size.
    Resize {
        /// New height in character rows.
        rows: u16,
        /// New width in character columns.
        cols: u16,
    },
    /// End the shell (the helper then ends as well).
    Kill,
}

/// Messages from the helper to Tangram.
#[derive(Debug, Clone)]
pub enum FromHost {
    /// The helper's first message: its protocol version and the secret from its command line.
    Hello {
        /// Protocol version the helper speaks.
        version: u16,
        /// The secret from the helper's command line.
        secret: Secret,
    },
    /// The shell runs; its process id.
    Started {
        /// Process ID of the shell.
        pid: u32,
    },
    /// Bytes the shell wrote.
    Output(Vec<u8>),
    /// The shell ended (`None`: unknown code).
    Exit {
        /// Exit code of the shell; `None` if unknown.
        code: Option<u32>,
    },
    /// The shell could not be started (English reason of the system, data).
    Failed {
        /// English reason of the system, for the log.
        reason: String,
    },
}

/// Kind and payload length from a header; refuses a payload over [`MAX_PAYLOAD`].
pub fn parse_header(h: &[u8; HEADER_LEN]) -> Result<(u8, usize), ProtoError> {
    let len = u32::from_le_bytes([h[1], h[2], h[3], h[4]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(ProtoError::TooLong(len));
    }
    Ok((h[0], len))
}

fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER_LEN + payload.len());
    v.push(kind);
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

impl ToHost {
    /// The message as bytes (header and payload). A `WELCOME` carries the secret: the buffer is cleared when
    /// dropped.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(match self {
            ToHost::Welcome(s) => frame(WELCOME, s.bytes()),
            ToHost::Start(s) => {
                let mut w = Writer::default();
                w.str(&s.program);
                w.u32(s.args.len() as u32);
                for a in &s.args {
                    w.str(a);
                }
                w.opt_str(s.cwd.as_deref());
                w.opt_str(s.alt_cwd.as_deref());
                w.u32(s.env.len() as u32);
                for (k, v) in &s.env {
                    w.str(k);
                    w.str(v);
                }
                w.u16(s.rows);
                w.u16(s.cols);
                frame(START, &w.0)
            }
            ToHost::Input(d) => frame(INPUT, d),
            ToHost::Resize { rows, cols } => {
                let mut w = Writer::default();
                w.u16(*rows);
                w.u16(*cols);
                frame(RESIZE, &w.0)
            }
            ToHost::Kill => frame(KILL, &[]),
        })
    }

    /// A message of `kind` with `payload`.
    pub fn decode(kind: u8, payload: &[u8]) -> Result<Self, ProtoError> {
        let mut r = Reader::new(payload);
        let m = match kind {
            WELCOME => ToHost::Welcome(r.secret()?),
            START => {
                let program = r.str()?;
                let n = r.count(MAX_ARGS)?;
                let args = (0..n).map(|_| r.str()).collect::<Result<_, _>>()?;
                let cwd = r.opt_str()?;
                let alt_cwd = r.opt_str()?;
                let n = r.count(MAX_ENV)?;
                let env = (0..n)
                    .map(|_| Ok((r.str()?, r.str()?)))
                    .collect::<Result<_, _>>()?;
                let rows = r.u16()?;
                let cols = r.u16()?;
                ToHost::Start(StartSpec {
                    program,
                    args,
                    cwd,
                    alt_cwd,
                    env,
                    rows,
                    cols,
                })
            }
            INPUT => return Ok(ToHost::Input(payload.to_vec())),
            RESIZE => ToHost::Resize {
                rows: r.u16()?,
                cols: r.u16()?,
            },
            KILL => ToHost::Kill,
            k => return Err(ProtoError::UnknownKind(k)),
        };
        r.end()?;
        Ok(m)
    }
}

impl FromHost {
    /// The message as bytes (header and payload); a `HELLO` carries the secret, the buffer is cleared when dropped.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(match self {
            FromHost::Hello { version, secret } => {
                let mut p = Zeroizing::new(Vec::with_capacity(34));
                p.extend_from_slice(&version.to_le_bytes());
                p.extend_from_slice(secret.bytes());
                frame(HELLO, &p)
            }
            FromHost::Started { pid } => frame(STARTED, &pid.to_le_bytes()),
            FromHost::Output(d) => frame(OUTPUT, d),
            FromHost::Exit { code } => frame(EXIT, &code.unwrap_or(u32::MAX).to_le_bytes()),
            FromHost::Failed { reason } => {
                let mut cut = reason.len().min(MAX_REASON);
                while !reason.is_char_boundary(cut) {
                    cut -= 1;
                }
                frame(FAILED, &reason.as_bytes()[..cut])
            }
        })
    }

    /// A message of `kind` with `payload`.
    pub fn decode(kind: u8, payload: &[u8]) -> Result<Self, ProtoError> {
        let mut r = Reader::new(payload);
        let m = match kind {
            HELLO => FromHost::Hello {
                version: r.u16()?,
                secret: r.secret()?,
            },
            STARTED => FromHost::Started { pid: r.u32()? },
            OUTPUT => return Ok(FromHost::Output(payload.to_vec())),
            EXIT => {
                let c = r.u32()?;
                FromHost::Exit {
                    code: (c != u32::MAX).then_some(c),
                }
            }
            FAILED => {
                if payload.len() > MAX_REASON {
                    return Err(ProtoError::Malformed("reason too long"));
                }
                return Ok(FromHost::Failed {
                    reason: String::from_utf8_lossy(payload).into_owned(),
                });
            }
            k => return Err(ProtoError::UnknownKind(k)),
        };
        r.end()?;
        Ok(m)
    }
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.0.push(1);
                self.str(s);
            }
            None => self.0.push(0),
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|e| *e <= self.b.len())
            .ok_or(ProtoError::Malformed("short payload"))?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, ProtoError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, ProtoError> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, ProtoError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn count(&mut self, max: usize) -> Result<usize, ProtoError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(ProtoError::Malformed("too many entries"));
        }
        Ok(n)
    }
    fn str(&mut self) -> Result<String, ProtoError> {
        let n = self.u32()? as usize;
        let s = self.take(n)?;
        String::from_utf8(s.to_vec()).map_err(|_| ProtoError::Malformed("text is not UTF-8"))
    }
    fn opt_str(&mut self) -> Result<Option<String>, ProtoError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.str()?)),
            _ => Err(ProtoError::Malformed("bad option flag")),
        }
    }
    fn secret(&mut self) -> Result<Secret, ProtoError> {
        let s = self.take(32)?;
        let mut b = Zeroizing::new([0u8; 32]);
        b.copy_from_slice(s);
        Ok(Secret(b))
    }
    fn end(&self) -> Result<(), ProtoError> {
        if self.pos == self.b.len() {
            Ok(())
        } else {
            Err(ProtoError::Malformed("trailing bytes"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(bytes: &[u8]) -> (u8, &[u8]) {
        let h: [u8; HEADER_LEN] = bytes[..HEADER_LEN].try_into().unwrap();
        let (kind, len) = parse_header(&h).unwrap();
        assert_eq!(len, bytes.len() - HEADER_LEN);
        (kind, &bytes[HEADER_LEN..])
    }

    fn to_host(m: &ToHost) -> ToHost {
        let b = m.encode();
        let (k, p) = split(&b);
        ToHost::decode(k, p).unwrap()
    }

    fn from_host(m: &FromHost) -> FromHost {
        let b = m.encode();
        let (k, p) = split(&b);
        FromHost::decode(k, p).unwrap()
    }

    #[test]
    fn messages_round_trip() {
        let spec = StartSpec {
            program: "C:\\Windows\\System32\\cmd.exe".into(),
            args: vec!["/k".into(), "echo ä ö".into(), String::new()],
            cwd: Some("C:\\work".into()),
            alt_cwd: None,
            env: vec![
                ("TANGRAM_X".into(), "1".into()),
                ("PATH".into(), "a;b".into()),
            ],
            rows: 40,
            cols: 120,
        };
        assert!(matches!(to_host(&ToHost::Start(spec.clone())), ToHost::Start(s) if s == spec));
        assert!(
            matches!(to_host(&ToHost::Input(b"dir\r".to_vec())), ToHost::Input(d) if d == b"dir\r")
        );
        assert!(matches!(
            to_host(&ToHost::Resize { rows: 3, cols: 7 }),
            ToHost::Resize { rows: 3, cols: 7 }
        ));
        assert!(matches!(to_host(&ToHost::Kill), ToHost::Kill));
        let s = Secret::random().unwrap();
        assert!(
            matches!(to_host(&ToHost::Welcome(s.clone())), ToHost::Welcome(x) if x.matches(&s))
        );

        assert!(matches!(
            from_host(&FromHost::Hello { version: VERSION, secret: s.clone() }),
            FromHost::Hello { version: VERSION, secret } if secret.matches(&s)
        ));
        assert!(matches!(
            from_host(&FromHost::Started { pid: 42 }),
            FromHost::Started { pid: 42 }
        ));
        assert!(
            matches!(from_host(&FromHost::Output(vec![1, 2])), FromHost::Output(d) if d == [1, 2])
        );
        assert!(matches!(
            from_host(&FromHost::Exit { code: Some(3) }),
            FromHost::Exit { code: Some(3) }
        ));
        assert!(matches!(
            from_host(&FromHost::Exit { code: None }),
            FromHost::Exit { code: None }
        ));
        assert!(matches!(
            from_host(&FromHost::Failed { reason: "nope".into() }),
            FromHost::Failed { reason } if reason == "nope"
        ));
    }

    #[test]
    fn bad_messages_are_refused() {
        // Too long announced.
        let mut h = [OUTPUT, 0, 0, 0, 0];
        h[1..].copy_from_slice(&((MAX_PAYLOAD + 1) as u32).to_le_bytes());
        assert_eq!(parse_header(&h), Err(ProtoError::TooLong(MAX_PAYLOAD + 1)));
        // Kinds of the other direction are unknown here.
        assert_eq!(
            ToHost::decode(HELLO, &[0; 34]).unwrap_err(),
            ProtoError::UnknownKind(HELLO)
        );
        assert_eq!(
            FromHost::decode(START, &[]).unwrap_err(),
            ProtoError::UnknownKind(START)
        );
        // Short and trailing payloads.
        assert!(ToHost::decode(WELCOME, &[0; 31]).is_err());
        assert!(ToHost::decode(WELCOME, &[0; 33]).is_err());
        assert!(ToHost::decode(RESIZE, &[0; 3]).is_err());
        assert!(ToHost::decode(KILL, &[0]).is_err());
        assert!(FromHost::decode(HELLO, &[0; 33]).is_err());
        // A string longer than the payload.
        assert!(ToHost::decode(START, &[255, 255, 255, 255]).is_err());
        // Invalid UTF-8.
        let mut p = vec![1, 0, 0, 0, 0xff];
        p.extend([0; 4]);
        assert!(ToHost::decode(START, &p).is_err());
    }

    #[test]
    fn the_command_line_is_strict() {
        let id = "0123456789abcdef0123456789abcdef".to_owned();
        let secret = "ab".repeat(32);
        let ok = HostArgs::parse(&[id.clone(), "4711".into(), secret.clone()]).unwrap();
        assert_eq!(ok.parent, 4711);
        assert_eq!(ok.id.to_hex(), id);
        assert_eq!(ok.secret.to_hex().as_str(), secret);
        assert_eq!(
            ok.id.pipe_name(),
            r"\\.\pipe\tangram-admin-0123456789abcdef0123456789abcdef"
        );
        assert_eq!(
            ok.parameters().as_str(),
            format!("--admin-host {id} 4711 {secret}")
        );
        let bad: Vec<Vec<String>> = vec![
            vec![],
            vec![id.clone(), "4711".into()],
            vec![id.clone(), "4711".into(), secret.clone(), "x".into()],
            vec![id.to_uppercase(), "4711".into(), secret.clone()],
            vec![id[1..].into(), "4711".into(), secret.clone()],
            vec![id.clone(), "+4711".into(), secret.clone()],
            vec![id.clone(), "04711".into(), secret.clone()],
            vec![id.clone(), "0".into(), secret.clone()],
            vec![id.clone(), "99999999999".into(), secret.clone()],
            vec![id.clone(), "4711".into(), secret[2..].into()],
            vec![id.clone(), "4711".into(), format!("{}g", &secret[1..])],
            vec![r"\\server\pipe\x".into(), "4711".into(), secret.clone()],
        ];
        for b in bad {
            assert!(HostArgs::parse(&b).is_none(), "{b:?}");
        }
    }

    #[test]
    fn secrets_compare_and_never_show() {
        let a = Secret::random().unwrap();
        let b = Secret::random().unwrap();
        assert!(a.matches(&a.clone()));
        assert!(!a.matches(&b));
        let hex = a.to_hex();
        assert!(!format!("{a:?}").contains(hex.as_str()));
        let args = HostArgs {
            id: PipeId::random().unwrap(),
            parent: 1,
            secret: a,
        };
        assert!(!format!("{args:?}").contains(hex.as_str()));
        assert_ne!(PipeId::random().unwrap(), PipeId::random().unwrap());
    }

    #[test]
    fn a_long_failure_reason_is_cut_on_a_character() {
        let reason = "ä".repeat(MAX_REASON);
        let FromHost::Failed { reason: back } = from_host(&FromHost::Failed { reason }) else {
            panic!()
        };
        assert!(back.len() <= MAX_REASON && back.chars().all(|c| c == 'ä'));
    }
}
