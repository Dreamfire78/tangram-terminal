//! Durable sessions on the wire: the session operations `0x80–0x85`, their replies, stream items and
//! errors, and the handshake of the link between a helper and the session daemon (`\0TNGRSES` / `\0TNGRSDM`).
//!
//! The program talks to the helper of its SSH connection; the helper forwards session requests almost 1:1 to the
//! daemon of the user on that host over a Unix socket, with the same framing and encoding.

use crate::switch::SwitchVia;
use crate::wire::{DecodeError, DecodeResult, Decoder, Encoder, Wire};
use std::fmt;
use std::time::SystemTime;

/// Version of the helper ↔ daemon protocol (the highest this build speaks). A helper and a daemon of one
/// [`SESSION_GENERATION`] agree on a common version in the handshake (`DaemonHello` / `DaemonWelcome`).
pub const SESSION_PROTOCOL: u16 = SESSION_GENERATION;
/// Lowest helper ↔ daemon protocol version this build speaks.
pub const MIN_SESSION_PROTOCOL: u16 = SESSION_GENERATION;

/// Generation of the session protocol. It names the daemon's socket and lock
/// (`sessions-v<G>.sock`, `daemon.lock` resp. `daemon-v<G>.lock`): a helper only reaches daemons of its own
/// generation. Versions inside one generation must stay compatible (overlapping ranges); a change an old daemon or
/// an old helper cannot follow starts a new generation. A new helper then starts its own daemon next to the old
/// one, so the program defers an update of the helper while a daemon of another generation still runs on the
/// target (its sessions could no longer be reached).
///
/// The feature `test-next-session-generation` (tests only, never in a release) builds the generation after it, to try an
/// incompatible update with two real helpers.
pub const SESSION_GENERATION: u16 = if cfg!(feature = "test-next-session-generation") {
    3
} else {
    2
};

/// Magic of the helper on the daemon socket.
pub const SESSION_CLIENT_MAGIC: [u8; 8] = *b"\0TNGRSES";
/// Magic of the daemon.
pub const SESSION_DAEMON_MAGIC: [u8; 8] = *b"\0TNGRSDM";

/// Sessions one daemon holds at most.
pub const MAX_SESSIONS: usize = 64;
/// Output ring of a session by default (fixed 2 MiB).
pub const DEFAULT_RING: u64 = 2 << 20;
/// Largest ring a client may ask for.
pub const MAX_RING: u64 = 16 << 20;
/// Smallest ring (a tiny ring would make every reattach a gap).
pub const MIN_RING: u64 = 4 << 10;
/// Largest `Output` item.
pub const OUTPUT_CHUNK: usize = 32 << 10;
/// Unacknowledged `Output` items while attached, by default.
pub const DEFAULT_WINDOW: u32 = 8;
/// Largest `SESSION_INPUT` the program sends in one request. Below the fragment size, so an input message is
/// always one frame and keeps its place among the others (the writer interleaves only multi-frame messages).
pub const MAX_INPUT: usize = 16 << 10;
/// Largest environment a `CREATE` may carry (entries).
pub const MAX_ENV: usize = 1024;

/// A session ID: exactly 32 lowercase hex characters (128 random bits, chosen by the program).
pub fn valid_session_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `SESSION_CREATE`: start a shell (or a command) on a new PTY that outlives the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateSession {
    /// ID of the session (lower-case hexadecimal).
    pub id: String,
    /// Program and arguments; `None`: the user's login shell (from the password database, never from the request).
    pub command: Option<Vec<String>>,
    /// Start folder; `None` or unusable: the home folder.
    pub cwd: Option<String>,
    /// The whole environment of the new process. The program sends only its own entries (`TERM`, shell
    /// integration); the helper puts the environment of the current SSH login underneath before forwarding.
    pub env: Vec<(String, String)>,
    /// Terminal width in character columns.
    pub cols: u16,
    /// Terminal height in character rows.
    pub rows: u16,
    /// Size of the output ring in bytes (clamped to `MIN_RING..=MAX_RING`).
    pub ring_limit: u64,
    /// A detached session ends after this many seconds; `None`: never.
    pub orphan_timeout_s: Option<u64>,
}

/// Bytes that must not show up anywhere: a password for `SESSION_SECRET`. `Debug` shows nothing, the
/// buffer is overwritten when dropped. Copies in frame buffers on the way are outside its control (as for the
/// SSH password).
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    /// Wraps `bytes`.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The bytes; the one place where the secret is read.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    /// Number of bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there is no byte.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBytes(***)")
    }
}

/// Longest password line `SESSION_SECRET` takes (a terminal line holds at most 4096 bytes in canonical mode).
pub const MAX_SECRET: usize = 1024;
/// Longest wait of `SESSION_SECRET` for the prompt.
pub const MAX_SECRET_WAIT_MS: u32 = 60_000;

/// `SESSION_SWITCH_SECRET`: a password for the `tt sudo` / `tt su` that waits for one in a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchSecret {
    /// ID of the session.
    pub id: String,
    /// The password as typed, with the line end.
    pub secret: SecretBytes,
    /// Longest wait for the prompt, in milliseconds (at most [`MAX_SECRET_WAIT_MS`]).
    pub wait_ms: u32,
    /// The kind of switch the password is for.
    pub via: SwitchVia,
    /// The target user the password is for, as in the command.
    pub target: String,
    /// For sudo: the user it asks, whose password this is. Empty: the login user; in the shell of another user that
    /// one. su asks for the password of the target, whoever calls it.
    pub asker: String,
}

pub(crate) fn encode_switch_secret(s: &SwitchSecret, e: &mut Encoder) {
    e.str(&s.id);
    e.bytes(s.secret.expose());
    e.u32(s.wait_ms);
    e.u8(match s.via {
        SwitchVia::Sudo => 1,
        SwitchVia::Su => 2,
    });
    e.str(&s.target);
    e.str(&s.asker);
}

pub(crate) fn decode_switch_secret(d: &mut Decoder<'_>) -> DecodeResult<SwitchSecret> {
    Ok(SwitchSecret {
        id: d.str()?,
        secret: SecretBytes::new(d.bytes()?),
        wait_ms: d.u32()?,
        via: match d.u8()? {
            1 => SwitchVia::Sudo,
            2 => SwitchVia::Su,
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "switch",
                    tag: other.into(),
                });
            }
        },
        target: d.str()?,
        asker: d.str()?,
    })
}

/// `SESSION_ATTACH` (stream): replay from `from` and follow the output. A second attach takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachSession {
    /// ID of the session to attach to.
    pub id: String,
    /// Offset of the first byte wanted; `None`: everything still held (after a restart of the program).
    pub from: Option<u64>,
    /// Terminal width in character columns.
    pub cols: u16,
    /// Terminal height in character rows.
    pub rows: u16,
    /// `Output` items the daemon may send before the first `CREDIT`.
    pub window: u32,
    /// Renews the orphan timeout (the setting may have changed since `CREATE`).
    pub orphan_timeout_s: Option<u64>,
}

pub(crate) fn encode_create(c: &CreateSession, e: &mut Encoder) {
    e.str(&c.id);
    e.opt(c.command.as_ref(), |e, v| e.list(v, |e, s| e.str(s)));
    e.opt_str(c.cwd.as_deref());
    e.list(&c.env, |e, (k, v)| {
        e.str(k);
        e.str(v);
    });
    e.u16(c.cols);
    e.u16(c.rows);
    e.u64(c.ring_limit);
    e.opt(c.orphan_timeout_s.as_ref(), |e, s| e.u64(*s));
}

pub(crate) fn decode_create(d: &mut Decoder<'_>) -> DecodeResult<CreateSession> {
    Ok(CreateSession {
        id: d.str()?,
        command: d.opt(|d| d.list(Decoder::str))?,
        cwd: d.opt_str()?,
        env: d.list(|d| Ok((d.str()?, d.str()?)))?,
        cols: d.u16()?,
        rows: d.u16()?,
        ring_limit: d.u64()?,
        orphan_timeout_s: d.opt(Decoder::u64)?,
    })
}

pub(crate) fn encode_attach(a: &AttachSession, e: &mut Encoder) {
    e.str(&a.id);
    e.opt(a.from.as_ref(), |e, f| e.u64(*f));
    e.u16(a.cols);
    e.u16(a.rows);
    e.u32(a.window);
    e.opt(a.orphan_timeout_s.as_ref(), |e, s| e.u64(*s));
}

pub(crate) fn decode_attach(d: &mut Decoder<'_>) -> DecodeResult<AttachSession> {
    Ok(AttachSession {
        id: d.str()?,
        from: d.opt(Decoder::u64)?,
        cols: d.u16()?,
        rows: d.u16()?,
        window: d.u32()?,
        orphan_timeout_s: d.opt(Decoder::u64)?,
    })
}

/// Whether the shell of a session still runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// The shell runs.
    Running,
    /// The shell ended; output and status stay until the program read them and closed the session (or the orphan
    /// timeout ends it). `signal`: name like `HUP`, `KILL`.
    Exited {
        /// Exit code; `None` if the shell ended by a signal.
        code: Option<i32>,
        /// Name of the signal that ended it (`HUP`, `KILL`); `None` if it ended by itself.
        signal: Option<String>,
    },
}

impl Wire for SessionState {
    fn encode(&self, e: &mut Encoder) {
        match self {
            SessionState::Running => e.u8(0),
            SessionState::Exited { code, signal } => {
                e.u8(1);
                e.opt(code.as_ref(), |e, c| e.i32(*c));
                e.opt_str(signal.as_deref());
            }
        }
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => SessionState::Running,
            1 => SessionState::Exited {
                code: d.opt(Decoder::i32)?,
                signal: d.opt_str()?,
            },
            t => {
                return Err(DecodeError::UnknownTag {
                    what: "session state",
                    tag: t.into(),
                });
            }
        })
    }
}

/// One entry of `SESSION_LIST`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// ID of the session.
    pub id: String,
    /// Whether the shell runs.
    pub state: SessionState,
    /// Whether a client is attached.
    pub attached: bool,
    /// Process ID of the shell.
    pub pid: u32,
    /// Short description of what runs (`-bash`, the command line).
    pub command: String,
    /// When the session was created.
    pub created: SystemTime,
    /// Since when no client is attached (`None` while attached).
    pub detached_since: Option<SystemTime>,
    /// Terminal width in character columns.
    pub cols: u16,
    /// Terminal height in character rows.
    pub rows: u16,
    /// End of the output (bytes since the start).
    pub written: u64,
    /// Oldest byte still held.
    pub oldest: u64,
}

impl Wire for SessionInfo {
    fn encode(&self, e: &mut Encoder) {
        e.str(&self.id);
        self.state.encode(e);
        e.bool(self.attached);
        e.u32(self.pid);
        e.str(&self.command);
        e.time(self.created);
        e.opt_time(self.detached_since);
        e.u16(self.cols);
        e.u16(self.rows);
        e.u64(self.written);
        e.u64(self.oldest);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            id: d.str()?,
            state: SessionState::decode(d)?,
            attached: d.bool()?,
            pid: d.u32()?,
            command: d.str()?,
            created: d.time()?,
            detached_since: d.opt_time()?,
            cols: d.u16()?,
            rows: d.u16()?,
            written: d.u64()?,
            oldest: d.u64()?,
        })
    }
}

/// First item of an attach stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachStart {
    /// End of the output at the time of the attach.
    pub written: u64,
    /// Oldest byte held.
    pub oldest: u64,
    /// Offset of the first `Output` byte that follows.
    pub start: u64,
    /// `from` was older than the ring: bytes between `from` and `start` are lost.
    pub gap: bool,
    /// Terminal modes in effect at `start` (escape sequences the program plays before the replay), from the mode
    /// track of the bytes that fell out of the ring. Empty when nothing differs from the defaults.
    pub modes: Vec<u8>,
}

impl Wire for AttachStart {
    fn encode(&self, e: &mut Encoder) {
        e.u64(self.written);
        e.u64(self.oldest);
        e.u64(self.start);
        e.bool(self.gap);
        e.bytes(&self.modes);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            written: d.u64()?,
            oldest: d.u64()?,
            start: d.u64()?,
            gap: d.bool()?,
            modes: d.bytes()?,
        })
    }
}

/// Why an attach stream ended (its final response).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// The program cancelled it (detach); the shell runs on.
    Detached,
    /// Another client attached.
    TakenOver,
    /// The shell ended (an `Exited` item came before).
    Exited,
    /// `SESSION_CLOSE` ended the session.
    Closed,
}

impl EndReason {
    fn code(self) -> u8 {
        match self {
            EndReason::Detached => 0,
            EndReason::TakenOver => 1,
            EndReason::Exited => 2,
            EndReason::Closed => 3,
        }
    }

    pub(crate) fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => EndReason::Detached,
            1 => EndReason::TakenOver,
            2 => EndReason::Exited,
            3 => EndReason::Closed,
            t => {
                return Err(DecodeError::UnknownTag {
                    what: "end reason",
                    tag: t.into(),
                });
            }
        })
    }

    pub(crate) fn encode(self, e: &mut Encoder) {
        e.u8(self.code());
    }
}

/// Kind of a session error (fixed wire codes; unknown codes read as `Other`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionErrorKind {
    /// No session with this ID (never created, closed, or the host restarted).
    NotFound,
    /// A session with this ID exists (a repeated `CREATE`: attach instead).
    AlreadyExists,
    /// Too many sessions, or a value out of range.
    Limit,
    /// The shell or command could not be started.
    Spawn,
    /// Folder or socket failed the safety checks (owner, mode, symlink).
    Unsafe,
    /// The daemon does not start or does not answer.
    Daemon,
    /// `SESSION_SECRET`: the session's own process did not wait for a password (no-echo line input in the
    /// foreground) within the time given; nothing was written.
    NoPrompt,
    /// `SESSION_SWITCH_SECRET`: a `tt sudo` / `tt su` waits, but of another kind or for another target; nothing was
    /// written.
    OtherSwitch,
    /// `SESSION_SWITCH_SECRET`: the daemon cannot make sure who would read the password (a switch in the shell of
    /// another user that does not answer, processes it may not look at), or the password is one of the login user and
    /// the shell another user's; nothing was written.
    Unverified,
    /// `SESSION_SWITCH_SECRET`: this switch got a password already (it was wrong if it asks again); nothing was
    /// written.
    AlreadySent,
    /// `SESSION_SWITCH_SECRET`: sudo waits, but asks another user than the one the password is of (the shell is not
    /// the one the program thinks); nothing was written.
    OtherAsker,
    /// Any other failure.
    Other,
}

impl SessionErrorKind {
    fn code(self) -> u8 {
        match self {
            SessionErrorKind::NotFound => 1,
            SessionErrorKind::AlreadyExists => 2,
            SessionErrorKind::Limit => 3,
            SessionErrorKind::Spawn => 4,
            SessionErrorKind::Unsafe => 5,
            SessionErrorKind::Daemon => 6,
            SessionErrorKind::NoPrompt => 7,
            SessionErrorKind::OtherSwitch => 8,
            SessionErrorKind::Unverified => 9,
            SessionErrorKind::AlreadySent => 10,
            SessionErrorKind::OtherAsker => 11,
            SessionErrorKind::Other => 0,
        }
    }

    fn from_code(c: u8) -> Self {
        match c {
            1 => SessionErrorKind::NotFound,
            2 => SessionErrorKind::AlreadyExists,
            3 => SessionErrorKind::Limit,
            4 => SessionErrorKind::Spawn,
            5 => SessionErrorKind::Unsafe,
            6 => SessionErrorKind::Daemon,
            7 => SessionErrorKind::NoPrompt,
            8 => SessionErrorKind::OtherSwitch,
            9 => SessionErrorKind::Unverified,
            10 => SessionErrorKind::AlreadySent,
            11 => SessionErrorKind::OtherAsker,
            _ => SessionErrorKind::Other,
        }
    }
}

/// A failed session operation (`RemoteError::Session`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionError {
    /// What failed.
    pub kind: SessionErrorKind,
    /// Detail (English, for diagnostics; the program words each kind itself and shows this only as data).
    pub text: String,
}

impl SessionError {
    /// An error of `kind` with the English `text`.
    pub fn new(kind: SessionErrorKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "session error ({:?}): {}", self.kind, self.text)
    }
}

impl Wire for SessionError {
    fn encode(&self, e: &mut Encoder) {
        e.u8(self.kind.code());
        e.str(&self.text);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            kind: SessionErrorKind::from_code(d.u8()?),
            text: d.str()?,
        })
    }
}

/// `SESSION_STATUS`: the session daemon of this host (of the helper's generation). The program shows the
/// number of sessions in the connections block and keeps the daemon out of "Beenden" in the process list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonStatus {
    /// Process ID of the daemon.
    pub pid: u32,
    /// Sessions the daemon holds (running or ended and not yet closed).
    pub sessions: u32,
    /// Protocol version agreed with the helper.
    pub version: u16,
}

impl Wire for DaemonStatus {
    fn encode(&self, e: &mut Encoder) {
        e.u32(self.pid);
        e.u32(self.sessions);
        e.u16(self.version);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            pid: d.u32()?,
            sessions: d.u32()?,
            version: d.u16()?,
        })
    }
}
/// Helper → daemon: first message on the socket (after the magic).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonHello {
    /// Lowest protocol version the helper speaks.
    pub min_version: u16,
    /// Highest protocol version the helper speaks.
    pub max_version: u16,
    /// Version of the helper (diagnostics).
    pub helper_version: String,
}

impl Wire for DaemonHello {
    fn encode(&self, e: &mut Encoder) {
        e.u16(self.min_version);
        e.u16(self.max_version);
        e.str(&self.helper_version);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            min_version: d.u16()?,
            max_version: d.u16()?,
            helper_version: d.str()?,
        })
    }
}

/// Daemon → helper: accepted (`version` > 0) or refused (`version` = 0, no common version).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonWelcome {
    /// Version chosen; 0 if there is no common one.
    pub version: u16,
    /// Lowest protocol version the daemon speaks.
    pub min_version: u16,
    /// Highest protocol version the daemon speaks.
    pub max_version: u16,
    /// Version of the daemon's binary (may be older than the helper after an update).
    pub daemon_version: String,
    /// Process ID of the daemon.
    pub pid: u32,
}

impl Wire for DaemonWelcome {
    fn encode(&self, e: &mut Encoder) {
        e.u16(self.version);
        e.u16(self.min_version);
        e.u16(self.max_version);
        e.str(&self.daemon_version);
        e.u32(self.pid);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            version: d.u16()?,
            min_version: d.u16()?,
            max_version: d.u16()?,
            daemon_version: d.str()?,
            pid: d.u32()?,
        })
    }
}

/// `session_warning` in the helper's `WELCOME`: logind ends all processes of the user at logout
/// (`KillUserProcesses=yes` without lingering), so sessions do not survive a disconnect.
pub const WARN_KILL_USER_PROCESSES: &str = "kill-user-processes";

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::codec::tests::roundtrip;
    use std::time::Duration;

    #[test]
    fn session_ids() {
        assert!(valid_session_id("0123456789abcdef0123456789abcdef"));
        assert!(!valid_session_id("0123456789ABCDEF0123456789abcdef"));
        assert!(!valid_session_id("0123456789abcdef0123456789abcde"));
        assert!(!valid_session_id("../../etc/passwd0123456789abcdef"));
        assert!(!valid_session_id(""));
    }

    #[test]
    fn info_start_state_and_error_roundtrip() {
        roundtrip(&SessionInfo {
            id: "a".repeat(32),
            state: SessionState::Exited {
                code: Some(-1),
                signal: Some("HUP".into()),
            },
            attached: true,
            pid: 77,
            command: "-bash".into(),
            created: SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 5),
            detached_since: Some(SystemTime::UNIX_EPOCH),
            cols: 80,
            rows: 24,
            written: u64::MAX,
            oldest: 3,
        });
        roundtrip(&SessionState::Running);
        roundtrip(&AttachStart {
            written: 10,
            oldest: 2,
            start: 2,
            gap: true,
            modes: b"\x1b[?1049h".to_vec(),
        });
        roundtrip(&SessionError::new(SessionErrorKind::Unsafe, "mode 0755"));
        roundtrip(&DaemonHello {
            min_version: 1,
            max_version: 2,
            helper_version: "0.0.0".into(),
        });
        roundtrip(&DaemonWelcome {
            version: 1,
            min_version: 1,
            max_version: 1,
            daemon_version: "0.0.0".into(),
            pid: 4,
        });
        roundtrip(&DaemonStatus {
            pid: 77,
            sessions: 3,
            version: 1,
        });
    }

    #[test]
    fn unknown_error_kind_reads_as_other() {
        let mut e = Encoder::new();
        e.u8(200);
        e.str("new");
        assert_eq!(
            SessionError::from_bytes(&e.into_bytes()).unwrap().kind,
            SessionErrorKind::Other
        );
    }

    #[test]
    fn a_secret_never_shows_in_debug() {
        let r = crate::msg::Request::SessionSecret {
            id: "a".repeat(32),
            secret: SecretBytes::new(b"hunter-two".to_vec()),
            wait_ms: 1,
        };
        let text = format!("{r:?}");
        assert!(!text.contains("hunter"), "{text}");
        assert!(text.contains("SecretBytes(***)"), "{text}");
    }

    #[test]
    fn password_error_kinds_roundtrip() {
        for kind in [
            SessionErrorKind::NoPrompt,
            SessionErrorKind::OtherSwitch,
            SessionErrorKind::Unverified,
            SessionErrorKind::AlreadySent,
            SessionErrorKind::OtherAsker,
        ] {
            roundtrip(&SessionError::new(kind, "why"));
        }
    }
}
