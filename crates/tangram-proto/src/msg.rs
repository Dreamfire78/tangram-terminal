//! Protocol messages: handshake, requests with operation codes, replies, stream items, errors.

use crate::session::{
    AttachSession, AttachStart, CreateSession, DaemonStatus, EndReason, SessionError, SessionInfo,
};
use crate::wire::{DecodeError, DecodeResult, Decoder, Encoder, Wire};
use std::fmt;
use std::time::Duration;
use tangram_fs::{
    Appended, Chunk, Encoding, Entry, FileContent, FileInfo, FollowEvent, FollowOptions, FsError,
    FsEvent, TextFormat,
};
use tangram_sys::{DiskUsage, ProcessInfo, Signal, SysError, SystemSample, TreeReport};

/// Protocol version spoken by this build.
pub const PROTOCOL_VERSION: u16 = 2;
/// Oldest protocol version this build still speaks.
pub const MIN_PROTOCOL_VERSION: u16 = 2;

/// The line `tangram-helper --version` prints, and with which the installation recognises a helper of this build.
/// The workspace shares one version, so the version of this crate is the one of the helper and of the program.
pub fn helper_version_line() -> String {
    format!(
        "tangram-helper {} protocol {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}",
        env!("CARGO_PKG_VERSION"),
    )
}

/// Capability names announced by the helper.
pub mod caps {
    /// Files: list, stat, create, rename, trash, remove, read and write.
    pub const FS: &str = "fs";
    /// Watching a folder or file (`WATCH`).
    pub const FS_WATCH: &str = "fs.watch";
    /// Following a growing file (`FOLLOW`).
    pub const FS_FOLLOW: &str = "fs.follow";
    /// Reading a file as a stream of chunks (`READ_STREAM`).
    pub const FS_READ_STREAM: &str = "fs.read_stream";
    /// Writing a file in pieces through a temporary file (`WRITE_OPEN` ... `WRITE_COMMIT`).
    pub const FS_WRITE_STREAM: &str = "fs.write_stream";
    /// Text in single-byte encodings (Windows-1252, ISO-8859-1/15): `READ_TEXT` and these encodings in `WRITE_FILE`.
    pub const FS_ENCODINGS: &str = "fs.encodings";
    /// System values and the process list (`SAMPLE`, `PROCESSES`, `TERMINATE`, `TERMINATE_TREE`).
    pub const SYS: &str = "sys";
    /// Regular samples as a stream (`SUBSCRIBE`).
    pub const SYS_SUBSCRIBE: &str = "sys.subscribe";
    /// Disk usage (`DISKS`). The disk I/O fields at the end of a sample need no capability (absent = empty).
    pub const SYS_DISKS: &str = "sys.disks";
    /// Samples carry the boot time of the machine (field appended to them; absent = unknown).
    pub const SYS_BOOT: &str = "sys.boot";
    /// Durable sessions: only on Unix with a working PTY.
    pub const SESSION: &str = "session";
    /// Commands from the remote shell (`tt`): the helper sends `EVENT` messages.
    pub const SHELL_COMMANDS: &str = "shell.commands";
    /// The helper took the client's keepalive from `HELLO`: it ends when nothing arrives from the client
    /// for the announced idle limit (a silently dropped connection).
    pub const KEEPALIVE: &str = "keepalive";
    /// Output streams of `tt view` (`befehl | tt view`, `tt view -- befehl`): the helper announces them with a
    /// `ShellEvent::Stream` and serves `SHELL_STREAM`. Also a capability of the **program** (in `HELLO`): only then
    /// does the helper offer streams to `tt` (an older program would drop the event).
    pub const SHELL_STREAM: &str = "shell.stream";
    /// `tt monitor` / `tt mon` / `tt procs` / `tt edit` of a new file: the helper announces them with
    /// `ShellEvent::Panel` / `ShellEvent::OpenNew`. A capability of the **program** (in `HELLO`): only then does
    /// the helper accept these commands (an older program would drop the events, and `tt` would say "ok").
    pub const SHELL_PANELS: &str = "shell.panels";
    /// `tt sudo` / `tt su`: the program (in `HELLO`) reads the markers of a switch in the output of durable sessions
    /// and opens the bridge ([`crate::switch`]). Only then does `tt` start a switch. Also a capability of the helper.
    pub const SHELL_SWITCH: &str = "shell.switch";
    /// Events of a bridge carry an ID and the program acknowledges each of them (`SHELL_ACK`). Named by both sides
    /// of a bridge; a normal connection has neither IDs nor acknowledgements.
    pub const SHELL_ACK: &str = "shell.ack";
    /// The helper forwards `SESSION_SWITCH_SECRET`. The session daemon may still be older and refuse it.
    pub const SESSION_SWITCH_SECRET: &str = "session.switch_secret";
}

/// The client's promise in `HELLO`: it sends something (at least a `PING`) every `interval`, so the helper
/// may treat `idle_limit` without any incoming byte as a dead connection. Older clients send none; then the helper
/// waits for the end of its input as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelloKeepalive {
    /// How often the client sends at least a `PING`.
    pub interval: Duration,
    /// Silence after which the helper may end.
    pub idle_limit: Duration,
}

/// Client → helper, first message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    /// Lowest protocol version the client speaks.
    pub min_version: u16,
    /// Highest protocol version the client speaks.
    pub max_version: u16,
    /// Version of the client program (for diagnostics).
    pub client_version: String,
    /// Largest message the client accepts (reassembled).
    pub max_message: u64,
    /// Appended later: the client's keepalive; absent from older clients (and older
    /// helpers ignore it).
    pub keepalive: Option<HelloKeepalive>,
    /// Appended later (after the keepalive): what the **client** can take from the helper, e.g.
    /// [`caps::SHELL_STREAM`]. Absent from older clients (empty); older helpers ignore it.
    pub accepts: Vec<String>,
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

impl Wire for Hello {
    fn encode(&self, e: &mut Encoder) {
        e.u16(self.min_version);
        e.u16(self.max_version);
        e.str(&self.client_version);
        e.u64(self.max_message);
        // Two plain numbers in milliseconds; 0/0 says "none" (the same as leaving them out).
        let (i, l) = self
            .keepalive
            .map_or((0, 0), |k| (millis(k.interval), millis(k.idle_limit)));
        e.u64(i);
        e.u64(l);
        e.list(&self.accepts, |e, a| e.str(a));
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        let min_version = d.u16()?;
        let max_version = d.u16()?;
        let client_version = d.str()?;
        let max_message = d.u64()?;
        let keepalive = if d.remaining() > 0 {
            let interval = d.u64()?;
            let idle_limit = d.u64()?;
            (interval > 0 && idle_limit > 0).then(|| HelloKeepalive {
                interval: Duration::from_millis(interval),
                idle_limit: Duration::from_millis(idle_limit),
            })
        } else {
            None
        };
        let accepts = if d.remaining() > 0 {
            d.list(Decoder::str)?
        } else {
            Vec::new()
        };
        Ok(Self {
            min_version,
            max_version,
            client_version,
            max_message,
            keepalive,
            accepts,
        })
    }
}

/// Path rules of the helper's system (defined in `tangram-fs`, wire codes: 0 = POSIX, 1 = Windows).
pub use tangram_fs::PathStyle;

/// Helper → client: accepted, with the chosen version and what the helper offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    /// Protocol version chosen.
    pub version: u16,
    /// Version of the helper program.
    pub helper_version: String,
    /// `std::env::consts::OS` of the helper (e.g. `linux`, `windows`).
    pub os: String,
    /// `std::env::consts::ARCH` of the helper (e.g. `x86_64`, `aarch64`).
    pub arch: String,
    /// Path rules of the helper's machine.
    pub path_style: PathStyle,
    /// Home folder of the user on that machine; `None` if unknown.
    pub home: Option<String>,
    /// Process ID of the helper.
    pub pid: u32,
    /// Capability names ([`caps`]) the helper offers.
    pub capabilities: Vec<String>,
    /// Largest message the helper accepts (reassembled).
    pub max_message: u64,
    /// Version of a session daemon that already runs for this user on the host; `None`: none runs (or
    /// an older helper that does not say).
    pub session_daemon_version: Option<String>,
    /// Why sessions may not survive a logout (e.g. [`crate::session::WARN_KILL_USER_PROCESSES`]).
    pub session_warning: Option<String>,
}

impl Welcome {
    /// Whether the helper offers capability `cap`.
    pub fn has(&self, cap: &str) -> bool {
        self.capabilities.iter().any(|c| c == cap)
    }
}

impl Wire for Welcome {
    fn encode(&self, e: &mut Encoder) {
        e.u16(self.version);
        e.str(&self.helper_version);
        e.str(&self.os);
        e.str(&self.arch);
        e.u8(match self.path_style {
            PathStyle::Posix => 0,
            PathStyle::Windows => 1,
        });
        e.opt_str(self.home.as_deref());
        e.u32(self.pid);
        e.list(&self.capabilities, |e, c| e.str(c));
        e.u64(self.max_message);
        // Appended later; older peers ignore them.
        e.opt_str(self.session_daemon_version.as_deref());
        e.opt_str(self.session_warning.as_deref());
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            version: d.u16()?,
            helper_version: d.str()?,
            os: d.str()?,
            arch: d.str()?,
            path_style: match d.u8()? {
                0 => PathStyle::Posix,
                1 => PathStyle::Windows,
                t => {
                    return Err(DecodeError::UnknownTag {
                        what: "path style",
                        tag: t.into(),
                    });
                }
            },
            home: d.opt_str()?,
            pid: d.u32()?,
            capabilities: d.list(Decoder::str)?,
            max_message: d.u64()?,
            // Absent in the WELCOME of older helpers.
            session_daemon_version: if d.remaining() > 0 {
                d.opt_str()?
            } else {
                None
            },
            session_warning: if d.remaining() > 0 {
                d.opt_str()?
            } else {
                None
            },
        })
    }
}

/// Helper → client: no common protocol version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reject {
    /// Lowest protocol version the helper speaks.
    pub min_version: u16,
    /// Highest protocol version the helper speaks.
    pub max_version: u16,
    /// Version of the helper program.
    pub helper_version: String,
    /// English reason, for diagnostics.
    pub message: String,
}

impl Wire for Reject {
    fn encode(&self, e: &mut Encoder) {
        e.u16(self.min_version);
        e.u16(self.max_version);
        e.str(&self.helper_version);
        e.str(&self.message);
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(Self {
            min_version: d.u16()?,
            max_version: d.u16()?,
            helper_version: d.str()?,
            message: d.str()?,
        })
    }
}

/// Highest version both sides speak, if any.
pub fn negotiate(client_min: u16, client_max: u16, own_min: u16, own_max: u16) -> Option<u16> {
    let v = client_max.min(own_max);
    (v >= client_min.max(own_min)).then_some(v)
}

/// Operation codes. Ranges: 0x10-0x2F files, 0x40-0x5F system, 0x80-0x9F reserved (durable
/// sessions), 0xA0-0xBF reserved (commands from the remote shell).
pub mod op {
    /// Operation code of [`Request::Ping`].
    pub const PING: u16 = 0x01;
    /// Operation code of [`Request::ListDir`].
    pub const LIST_DIR: u16 = 0x10;
    /// Operation code of [`Request::Stat`].
    pub const STAT: u16 = 0x11;
    /// Operation code of [`Request::CreateDir`].
    pub const CREATE_DIR: u16 = 0x12;
    /// Operation code of [`Request::CreateFile`].
    pub const CREATE_FILE: u16 = 0x13;
    /// Operation code of [`Request::Rename`].
    pub const RENAME: u16 = 0x14;
    /// Operation code of [`Request::Trash`].
    pub const TRASH: u16 = 0x15;
    /// Operation code of [`Request::Remove`].
    pub const REMOVE: u16 = 0x16;
    /// Operation code of [`Request::FileInfo`].
    pub const FILE_INFO: u16 = 0x17;
    /// Operation code of [`Request::ReadFile`].
    pub const READ_FILE: u16 = 0x18;
    /// Operation code of [`Request::ReadBytes`].
    pub const READ_BYTES: u16 = 0x19;
    /// Operation code of [`Request::WriteFile`].
    pub const WRITE_FILE: u16 = 0x1A;
    /// Operation code of [`Request::ReadTail`].
    pub const READ_TAIL: u16 = 0x1B;
    /// Operation code of [`Request::ReadAppended`].
    pub const READ_APPENDED: u16 = 0x1C;
    /// Operation code of [`Request::ReadRange`].
    pub const READ_RANGE: u16 = 0x1D;
    /// Operation code of [`Request::Watch`].
    pub const WATCH: u16 = 0x20;
    /// Operation code of [`Request::Follow`].
    pub const FOLLOW: u16 = 0x21;
    /// Operation code of [`Request::ReadStream`].
    pub const READ_STREAM: u16 = 0x22;
    /// File written in pieces (capability `fs.write_stream`).
    pub const WRITE_OPEN: u16 = 0x23;
    /// Operation code of [`Request::WriteChunk`].
    pub const WRITE_CHUNK: u16 = 0x24;
    /// Operation code of [`Request::WriteCommit`].
    pub const WRITE_COMMIT: u16 = 0x25;
    /// Operation code of [`Request::WriteAbort`].
    pub const WRITE_ABORT: u16 = 0x26;
    /// A text file with detection of single-byte encodings or in a given encoding (capability `fs.encodings`).
    pub const READ_TEXT: u16 = 0x27;
    /// Operation code of [`Request::Sample`].
    pub const SAMPLE: u16 = 0x40;
    /// Operation code of [`Request::Processes`].
    pub const PROCESSES: u16 = 0x41;
    /// Operation code of [`Request::Terminate`].
    pub const TERMINATE: u16 = 0x42;
    /// Operation code of [`Request::TerminateTree`].
    pub const TERMINATE_TREE: u16 = 0x43;
    /// Disk usage (capability `sys.disks`).
    pub const DISKS: u16 = 0x44;
    /// Operation code of [`Request::Subscribe`].
    pub const SUBSCRIBE: u16 = 0x50;
    /// Durable sessions (`crate::session`).
    pub const SESSION_LIST: u16 = 0x80;
    /// Operation code of [`Request::SessionCreate`].
    pub const SESSION_CREATE: u16 = 0x81;
    /// Operation code of [`Request::SessionAttach`].
    pub const SESSION_ATTACH: u16 = 0x82;
    /// Operation code of [`Request::SessionInput`].
    pub const SESSION_INPUT: u16 = 0x83;
    /// Operation code of [`Request::SessionResize`].
    pub const SESSION_RESIZE: u16 = 0x84;
    /// Operation code of [`Request::SessionClose`].
    pub const SESSION_CLOSE: u16 = 0x85;
    /// The daemon of this host if one runs; never starts one.
    pub const SESSION_STATUS: u16 = 0x86;
    /// A password for the session's own process, written only while it reads one.
    pub const SESSION_SECRET: u16 = 0x87;
    /// A password for a `tt sudo` / `tt su` of a session (capability `session.switch_secret`).
    pub const SESSION_SWITCH_SECRET: u16 = 0x88;
    /// The output stream of a `tt view` in a shell of this connection (capability `shell.stream`).
    pub const SHELL_STREAM: u16 = 0xA0;
    /// The program got an event of a bridge (capability `shell.ack`).
    pub const SHELL_ACK: u16 = 0xA1;
}

/// A request from the client. Stream requests (`Watch`, `Follow`, `ReadStream`, `Subscribe`) answer with
/// `Item::Started`, then items, and finally one response.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Checks that the helper answers (also the keepalive).
    Ping,
    /// Lists a directory.
    ListDir {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Metadata of one path.
    Stat {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Creates a directory.
    CreateDir {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Creates an empty file.
    CreateFile {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Renames or moves within a volume.
    Rename {
        /// Path to rename.
        from: String,
        /// The new path.
        to: String,
    },
    /// Moves to the trash; never deletes permanently.
    Trash {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Deletes permanently (folders recursively).
    Remove {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Size and flags of a file without reading it.
    FileInfo {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Reads a text file for the editor.
    ReadFile {
        /// Absolute path on the helper's machine.
        path: String,
        /// Largest file size in bytes; a larger file fails with `TooLarge`.
        max_bytes: u64,
    },
    /// Reads the raw bytes of a file.
    ReadBytes {
        /// Absolute path on the helper's machine.
        path: String,
        /// Largest file size in bytes; a larger file fails with `TooLarge`.
        max_bytes: u64,
    },
    /// `format.raw` travels as a `bool` at the end of the message (only with `fs.encodings`; an older helper
    /// would ignore it).
    WriteFile {
        /// Absolute path on the helper's machine.
        path: String,
        /// The new content; the line ending comes from `format`.
        text: String,
        /// Encoding and line ending to write with.
        format: TextFormat,
        /// Modification time seen at read time; if the file changed since, the write fails with `Conflict`.
        expected_modified: Option<std::time::SystemTime>,
    },
    /// Reads the last lines of a file.
    ReadTail {
        /// Absolute path on the helper's machine.
        path: String,
        /// Most lines to return.
        max_lines: u64,
        /// Most bytes to return.
        max_bytes: u64,
    },
    /// Reads what was appended after an offset.
    ReadAppended {
        /// Absolute path on the helper's machine.
        path: String,
        /// Byte offset to read from.
        offset: u64,
        /// Most bytes to return.
        max_bytes: u64,
    },
    /// Reads a range of raw bytes.
    ReadRange {
        /// Absolute path on the helper's machine.
        path: String,
        /// Byte offset of the first byte.
        offset: u64,
        /// Most bytes to return.
        max_len: u64,
    },
    /// Like `ReadFile`, but may answer with a single-byte encoding: `None` detects (Windows-1252 for text that
    /// is neither UTF-8 nor UTF-16), `Some` reads in that encoding (`NotText` if the bytes are not valid in it).
    /// `raw` (only with `Some`): a file that is not text, opened anyway (`tangram_fs::decode_raw`).
    ReadText {
        /// Absolute path on the helper's machine.
        path: String,
        /// Largest file size in bytes; a larger file fails with `TooLarge`.
        max_bytes: u64,
        /// Encoding to read in; `None`: detect it.
        encoding: Option<Encoding>,
        /// Open a file that is not text anyway (`tangram_fs::decode_raw`).
        raw: bool,
    },
    /// Watches a folder or file; a stream of [`Item::FsEvent`].
    Watch {
        /// Absolute path on the helper's machine.
        path: String,
    },
    /// Follows a growing file like `tail -F`; a stream of [`Item::Follow`].
    Follow {
        /// Absolute path on the helper's machine.
        path: String,
        /// Number of last lines delivered at the start.
        initial_lines: u64,
        /// Time between two looks at the file.
        interval: std::time::Duration,
        /// Most bytes in one event.
        max_chunk: u64,
    },
    /// Raw bytes in chunks with credit-based flow control: at most `window` chunks unacknowledged.
    ReadStream {
        /// Absolute path on the helper's machine.
        path: String,
        /// Most bytes to send.
        max_bytes: u64,
        /// Size of one chunk in bytes.
        chunk: u64,
        /// Number of chunks the helper may send before the first `CREDIT`.
        window: u32,
    },
    /// Start writing `path` through a temporary file next to it. `token` is chosen by the client and
    /// names the file in the following requests; answer `Reply::Unit`.
    WriteOpen {
        /// Chosen by the client; names the file in the following requests.
        token: u64,
        /// Absolute path on the helper's machine.
        path: String,
        /// Unix permission bits of the new file; `None`: the default.
        mode: Option<u32>,
    },
    /// Bytes at `offset` of the file `token`; pieces may be handled in any order. Answer `Reply::Unit` once
    /// written (the client keeps a window of unanswered pieces).
    WriteChunk {
        /// Chosen by the client; names the file in the following requests.
        token: u64,
        /// Byte offset in the file.
        offset: u64,
        /// The bytes to write.
        data: Vec<u8>,
    },
    /// Check the size, set the time, move the file to its target (`replace`: an existing one); answer
    /// `Reply::Unit`. The token is gone afterwards, also after an error (the temporary file is removed).
    WriteCommit {
        /// Chosen by the client; names the file in the following requests.
        token: u64,
        /// Expected final size in bytes.
        size: u64,
        /// Replace an existing file at the target.
        replace: bool,
        /// Modification time to set; `None`: leave the time of writing.
        modified: Option<std::time::SystemTime>,
    },
    /// Remove the temporary file of `token`; answer `Reply::Unit` (also for an unknown token).
    WriteAbort {
        /// Chosen by the client; names the file in the following requests.
        token: u64,
    },
    /// One measurement of the system values.
    Sample,
    /// The process list.
    Processes,
    /// Ends a process.
    Terminate {
        /// Process ID.
        pid: u32,
        /// Signal to send.
        signal: Signal,
    },
    /// Ends a process and its children.
    TerminateTree {
        /// Process ID.
        pid: u32,
        /// Signal to send.
        signal: Signal,
    },
    /// Regular system samples; a stream of [`Item::Sample`].
    Subscribe {
        /// Time between two samples.
        interval: std::time::Duration,
    },
    /// `DISKS`: usage of the mounted file systems, answer `Reply::Disks`. Takes up to the helper's time
    /// limit for hanging mounts.
    Disks,
    /// Durable sessions. `SessionAttach` is a stream: `Item::SessionStarted`, `SessionOutput`s, maybe
    /// `SessionExited`, then `Reply::SessionEnd`. Input and resize keep their order per session.
    SessionList,
    /// Starts a new session.
    SessionCreate(CreateSession),
    /// Attaches to a session and follows its output.
    SessionAttach(AttachSession),
    /// Types bytes into the terminal of a session.
    SessionInput {
        /// ID of the session.
        id: String,
        /// Bytes to type into the terminal.
        bytes: Vec<u8>,
    },
    /// Changes the terminal size of a session.
    SessionResize {
        /// ID of the session.
        id: String,
        /// Terminal width in character columns.
        cols: u16,
        /// Terminal height in character rows.
        rows: u16,
    },
    /// Ends a session and forgets it.
    SessionClose {
        /// ID of the session.
        id: String,
    },
    /// `SESSION_STATUS`: the session daemon of this host if one runs, without starting one.
    SessionStatus,
    /// `SESSION_SECRET`: `secret` goes to the session's terminal only once the session's own process
    /// group is in the foreground and reads a line without echo (a password prompt of sudo/su), waiting up to
    /// `wait_ms`; else nothing is written (`SessionErrorKind::NoPrompt`). Answer `Reply::Unit` when written. An
    /// older daemon answers an error and writes nothing.
    SessionSecret {
        /// ID of the session.
        id: String,
        /// The password.
        secret: crate::session::SecretBytes,
        /// Longest wait for the prompt, in milliseconds (at most [`crate::session::MAX_SECRET_WAIT_MS`]).
        wait_ms: u32,
    },
    /// `SESSION_SWITCH_SECRET`: a password for a running `tt sudo` / `tt su`. The daemon writes it only when it has
    /// seen itself that exactly this switch waits for it. Answer `Reply::Unit` when written; an older daemon answers
    /// an error and writes nothing. [`crate::Connection::switch_password`] sends it.
    SessionSwitchSecret(crate::session::SwitchSecret),
    /// `SHELL_STREAM`: take the stream `stream` the helper announced (`ShellEvent::Stream`). A stream with credits
    /// (`window` at first, one `CREDIT` per further chunk): `Item::Started`, `Item::ShellData`s, then
    /// `Reply::ShellEnd`. `CANCEL` closes the stream (the `tt` process ends, its command too).
    ShellStream {
        /// ID of the stream the helper announced.
        stream: u64,
        /// Number of chunks the helper may send before the first `CREDIT`.
        window: u32,
    },
    /// `SHELL_ACK`: the program got the `EVENT` with this ID (only over a bridge, [`crate::switch`]).
    ShellAck {
        /// ID of the `EVENT` message.
        event: u64,
    },
}

impl Request {
    /// The operation code of this request ([`op`]).
    pub fn op(&self) -> u16 {
        match self {
            Request::Ping => op::PING,
            Request::ListDir { .. } => op::LIST_DIR,
            Request::Stat { .. } => op::STAT,
            Request::CreateDir { .. } => op::CREATE_DIR,
            Request::CreateFile { .. } => op::CREATE_FILE,
            Request::Rename { .. } => op::RENAME,
            Request::Trash { .. } => op::TRASH,
            Request::Remove { .. } => op::REMOVE,
            Request::FileInfo { .. } => op::FILE_INFO,
            Request::ReadFile { .. } => op::READ_FILE,
            Request::ReadBytes { .. } => op::READ_BYTES,
            Request::WriteFile { .. } => op::WRITE_FILE,
            Request::ReadTail { .. } => op::READ_TAIL,
            Request::ReadAppended { .. } => op::READ_APPENDED,
            Request::ReadRange { .. } => op::READ_RANGE,
            Request::ReadText { .. } => op::READ_TEXT,
            Request::Watch { .. } => op::WATCH,
            Request::Follow { .. } => op::FOLLOW,
            Request::ReadStream { .. } => op::READ_STREAM,
            Request::WriteOpen { .. } => op::WRITE_OPEN,
            Request::WriteChunk { .. } => op::WRITE_CHUNK,
            Request::WriteCommit { .. } => op::WRITE_COMMIT,
            Request::WriteAbort { .. } => op::WRITE_ABORT,
            Request::Sample => op::SAMPLE,
            Request::Processes => op::PROCESSES,
            Request::Terminate { .. } => op::TERMINATE,
            Request::TerminateTree { .. } => op::TERMINATE_TREE,
            Request::Disks => op::DISKS,
            Request::Subscribe { .. } => op::SUBSCRIBE,
            Request::SessionList => op::SESSION_LIST,
            Request::SessionCreate(_) => op::SESSION_CREATE,
            Request::SessionAttach(_) => op::SESSION_ATTACH,
            Request::SessionInput { .. } => op::SESSION_INPUT,
            Request::SessionResize { .. } => op::SESSION_RESIZE,
            Request::SessionClose { .. } => op::SESSION_CLOSE,
            Request::SessionStatus => op::SESSION_STATUS,
            Request::SessionSecret { .. } => op::SESSION_SECRET,
            Request::SessionSwitchSecret(_) => op::SESSION_SWITCH_SECRET,
            Request::ShellStream { .. } => op::SHELL_STREAM,
            Request::ShellAck { .. } => op::SHELL_ACK,
        }
    }

    /// Whether the request answers with stream items.
    pub fn is_stream(&self) -> bool {
        matches!(
            self,
            Request::Watch { .. }
                | Request::Follow { .. }
                | Request::ReadStream { .. }
                | Request::Subscribe { .. }
                | Request::SessionAttach(_)
                | Request::ShellStream { .. }
        )
    }

    /// A durable-session operation (forwarded to the session daemon).
    pub fn is_session(&self) -> bool {
        (op::SESSION_LIST..=0x9F).contains(&self.op())
    }

    /// A `Follow` request for `path` with the options `o`.
    pub fn follow(path: &str, o: FollowOptions) -> Self {
        Request::Follow {
            path: path.to_owned(),
            initial_lines: o.initial_lines as u64,
            interval: o.interval,
            max_chunk: o.max_chunk,
        }
    }
}

impl Wire for Request {
    fn encode(&self, e: &mut Encoder) {
        e.u16(self.op());
        match self {
            Request::Ping | Request::Sample | Request::Processes | Request::Disks => {}
            Request::ListDir { path }
            | Request::Stat { path }
            | Request::CreateDir { path }
            | Request::CreateFile { path }
            | Request::Trash { path }
            | Request::Remove { path }
            | Request::FileInfo { path }
            | Request::Watch { path } => e.str(path),
            Request::Rename { from, to } => {
                e.str(from);
                e.str(to);
            }
            Request::ReadFile { path, max_bytes } | Request::ReadBytes { path, max_bytes } => {
                e.str(path);
                e.u64(*max_bytes);
            }
            Request::WriteFile {
                path,
                text,
                format,
                expected_modified,
            } => {
                e.str(path);
                e.str(text);
                format.encode(e);
                e.opt_time(*expected_modified);
                e.bool(format.raw);
            }
            Request::ReadTail {
                path,
                max_lines,
                max_bytes,
            } => {
                e.str(path);
                e.u64(*max_lines);
                e.u64(*max_bytes);
            }
            Request::ReadAppended {
                path,
                offset,
                max_bytes,
            } => {
                e.str(path);
                e.u64(*offset);
                e.u64(*max_bytes);
            }
            Request::ReadRange {
                path,
                offset,
                max_len,
            } => {
                e.str(path);
                e.u64(*offset);
                e.u64(*max_len);
            }
            Request::ReadText {
                path,
                max_bytes,
                encoding,
                raw,
            } => {
                e.str(path);
                e.u64(*max_bytes);
                e.opt(encoding.as_ref(), |e, x| x.encode(e));
                e.bool(*raw);
            }
            Request::Follow {
                path,
                initial_lines,
                interval,
                max_chunk,
            } => {
                e.str(path);
                e.u64(*initial_lines);
                e.duration(*interval);
                e.u64(*max_chunk);
            }
            Request::ReadStream {
                path,
                max_bytes,
                chunk,
                window,
            } => {
                e.str(path);
                e.u64(*max_bytes);
                e.u64(*chunk);
                e.u32(*window);
            }
            Request::WriteOpen { token, path, mode } => {
                e.u64(*token);
                e.str(path);
                e.opt(mode.as_ref(), |e, m| e.u32(*m));
            }
            Request::WriteChunk {
                token,
                offset,
                data,
            } => {
                e.u64(*token);
                e.u64(*offset);
                e.bytes(data);
            }
            Request::WriteCommit {
                token,
                size,
                replace,
                modified,
            } => {
                e.u64(*token);
                e.u64(*size);
                e.bool(*replace);
                e.opt_time(*modified);
            }
            Request::WriteAbort { token } => e.u64(*token),
            Request::Terminate { pid, signal } | Request::TerminateTree { pid, signal } => {
                e.u32(*pid);
                signal.encode(e);
            }
            Request::Subscribe { interval } => e.duration(*interval),
            Request::SessionList => {}
            Request::SessionCreate(c) => crate::session::encode_create(c, e),
            Request::SessionAttach(a) => crate::session::encode_attach(a, e),
            Request::SessionInput { id, bytes } => {
                e.str(id);
                e.bytes(bytes);
            }
            Request::SessionResize { id, cols, rows } => {
                e.str(id);
                e.u16(*cols);
                e.u16(*rows);
            }
            Request::SessionClose { id } => e.str(id),
            Request::SessionStatus => {}
            Request::SessionSecret {
                id,
                secret,
                wait_ms,
            } => {
                e.str(id);
                e.bytes(secret.expose());
                e.u32(*wait_ms);
            }
            Request::SessionSwitchSecret(s) => crate::session::encode_switch_secret(s, e),
            Request::ShellStream { stream, window } => {
                e.u64(*stream);
                e.u32(*window);
            }
            Request::ShellAck { event } => e.u64(*event),
        }
    }

    /// Unknown operation codes fail with `UnknownTag { what: "op", .. }`; the helper answers `Unsupported`.
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        let code = d.u16()?;
        Ok(match code {
            op::PING => Request::Ping,
            op::LIST_DIR => Request::ListDir { path: d.str()? },
            op::STAT => Request::Stat { path: d.str()? },
            op::CREATE_DIR => Request::CreateDir { path: d.str()? },
            op::CREATE_FILE => Request::CreateFile { path: d.str()? },
            op::RENAME => Request::Rename {
                from: d.str()?,
                to: d.str()?,
            },
            op::TRASH => Request::Trash { path: d.str()? },
            op::REMOVE => Request::Remove { path: d.str()? },
            op::FILE_INFO => Request::FileInfo { path: d.str()? },
            op::READ_FILE => Request::ReadFile {
                path: d.str()?,
                max_bytes: d.u64()?,
            },
            op::READ_BYTES => Request::ReadBytes {
                path: d.str()?,
                max_bytes: d.u64()?,
            },
            op::WRITE_FILE => {
                let (path, text) = (d.str()?, d.str()?);
                let mut format = TextFormat::decode(d)?;
                let expected_modified = d.opt_time()?;
                // Absent from older clients.
                format.raw = d.remaining() > 0 && d.bool()?;
                Request::WriteFile {
                    path,
                    text,
                    format,
                    expected_modified,
                }
            }
            op::READ_TAIL => Request::ReadTail {
                path: d.str()?,
                max_lines: d.u64()?,
                max_bytes: d.u64()?,
            },
            op::READ_APPENDED => Request::ReadAppended {
                path: d.str()?,
                offset: d.u64()?,
                max_bytes: d.u64()?,
            },
            op::READ_RANGE => Request::ReadRange {
                path: d.str()?,
                offset: d.u64()?,
                max_len: d.u64()?,
            },
            op::READ_TEXT => Request::ReadText {
                path: d.str()?,
                max_bytes: d.u64()?,
                encoding: d.opt(Encoding::decode)?,
                raw: d.remaining() > 0 && d.bool()?,
            },
            op::WATCH => Request::Watch { path: d.str()? },
            op::FOLLOW => Request::Follow {
                path: d.str()?,
                initial_lines: d.u64()?,
                interval: d.duration()?,
                max_chunk: d.u64()?,
            },
            op::READ_STREAM => Request::ReadStream {
                path: d.str()?,
                max_bytes: d.u64()?,
                chunk: d.u64()?,
                window: d.u32()?,
            },
            op::WRITE_OPEN => Request::WriteOpen {
                token: d.u64()?,
                path: d.str()?,
                mode: d.opt(Decoder::u32)?,
            },
            op::WRITE_CHUNK => Request::WriteChunk {
                token: d.u64()?,
                offset: d.u64()?,
                data: d.bytes()?,
            },
            op::WRITE_COMMIT => Request::WriteCommit {
                token: d.u64()?,
                size: d.u64()?,
                replace: d.bool()?,
                modified: d.opt_time()?,
            },
            op::WRITE_ABORT => Request::WriteAbort { token: d.u64()? },
            op::SAMPLE => Request::Sample,
            op::PROCESSES => Request::Processes,
            op::DISKS => Request::Disks,
            op::TERMINATE => Request::Terminate {
                pid: d.u32()?,
                signal: Signal::decode(d)?,
            },
            op::TERMINATE_TREE => Request::TerminateTree {
                pid: d.u32()?,
                signal: Signal::decode(d)?,
            },
            op::SUBSCRIBE => Request::Subscribe {
                interval: d.duration()?,
            },
            op::SESSION_LIST => Request::SessionList,
            op::SESSION_CREATE => Request::SessionCreate(crate::session::decode_create(d)?),
            op::SESSION_ATTACH => Request::SessionAttach(crate::session::decode_attach(d)?),
            op::SESSION_INPUT => Request::SessionInput {
                id: d.str()?,
                bytes: d.bytes()?,
            },
            op::SESSION_RESIZE => Request::SessionResize {
                id: d.str()?,
                cols: d.u16()?,
                rows: d.u16()?,
            },
            op::SESSION_CLOSE => Request::SessionClose { id: d.str()? },
            op::SESSION_STATUS => Request::SessionStatus,
            op::SESSION_SECRET => Request::SessionSecret {
                id: d.str()?,
                secret: crate::session::SecretBytes::new(d.bytes()?),
                wait_ms: d.u32()?,
            },
            op::SESSION_SWITCH_SECRET => {
                Request::SessionSwitchSecret(crate::session::decode_switch_secret(d)?)
            }
            op::SHELL_STREAM => Request::ShellStream {
                stream: d.u64()?,
                window: d.u32()?,
            },
            op::SHELL_ACK => Request::ShellAck { event: d.u64()? },
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "op",
                    tag: other.into(),
                });
            }
        })
    }
}

/// Successful result of a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// No data: the request worked.
    Unit,
    /// The entries of a directory.
    Entries(Vec<Entry>),
    /// One entry.
    Entry(Entry),
    /// Size and flags of a file.
    FileInfo(FileInfo),
    /// The content of a file: text or not text.
    Content(FileContent),
    /// Raw bytes.
    Bytes(Vec<u8>),
    /// Text read from a file.
    Chunk(Chunk),
    /// Data appended to a file.
    Appended(Appended),
    /// One measurement of the system values.
    Sample(SystemSample),
    /// The process list.
    Processes(Vec<ProcessInfo>),
    /// Which processes of a tree were ended.
    TreeReport(TreeReport),
    /// End of a stream that ended by itself (e.g. all bytes sent); `bytes` = total payload bytes sent.
    Done {
        /// Total payload bytes sent.
        bytes: u64,
    },
    /// `SESSION_LIST`.
    Sessions(Vec<SessionInfo>),
    /// `SESSION_CREATE`: process id of the new shell.
    Pid(u32),
    /// End of a `SESSION_ATTACH` stream.
    SessionEnd(EndReason),
    /// `SESSION_STATUS`: `None` when no daemon runs.
    SessionStatus(Option<DaemonStatus>),
    /// `DISKS`.
    Disks(Vec<DiskUsage>),
    /// End of a `SHELL_STREAM` stream: how the `tt` side ended.
    ShellEnd(crate::pipe::StreamEnd),
}

impl Reply {
    /// Short name of the variant, for error messages.
    pub fn name(&self) -> &'static str {
        match self {
            Reply::Unit => "unit",
            Reply::Entries(_) => "entries",
            Reply::Entry(_) => "entry",
            Reply::FileInfo(_) => "file info",
            Reply::Content(_) => "content",
            Reply::Bytes(_) => "bytes",
            Reply::Chunk(_) => "chunk",
            Reply::Appended(_) => "appended",
            Reply::Sample(_) => "sample",
            Reply::Processes(_) => "processes",
            Reply::TreeReport(_) => "tree report",
            Reply::Done { .. } => "done",
            Reply::Sessions(_) => "sessions",
            Reply::Pid(_) => "pid",
            Reply::SessionEnd(_) => "session end",
            Reply::SessionStatus(_) => "session status",
            Reply::Disks(_) => "disks",
            Reply::ShellEnd(_) => "shell end",
        }
    }
}

impl Wire for Reply {
    fn encode(&self, e: &mut Encoder) {
        match self {
            Reply::Unit => e.u8(0),
            Reply::Entries(v) => {
                e.u8(1);
                e.list(v, |e, x| x.encode(e));
            }
            Reply::Entry(x) => {
                e.u8(2);
                x.encode(e);
            }
            Reply::FileInfo(x) => {
                e.u8(3);
                x.encode(e);
            }
            Reply::Content(x) => {
                e.u8(4);
                x.encode(e);
            }
            Reply::Bytes(b) => {
                e.u8(5);
                e.bytes(b);
            }
            Reply::Chunk(x) => {
                e.u8(6);
                x.encode(e);
            }
            Reply::Appended(x) => {
                e.u8(7);
                x.encode(e);
            }
            Reply::Sample(x) => {
                e.u8(8);
                x.encode(e);
            }
            Reply::Processes(v) => {
                e.u8(9);
                e.list(v, |e, x| x.encode(e));
            }
            Reply::TreeReport(x) => {
                e.u8(10);
                x.encode(e);
            }
            Reply::Done { bytes } => {
                e.u8(11);
                e.u64(*bytes);
            }
            Reply::Sessions(v) => {
                e.u8(12);
                e.list(v, |e, x| x.encode(e));
            }
            Reply::Pid(p) => {
                e.u8(13);
                e.u32(*p);
            }
            Reply::SessionEnd(r) => {
                e.u8(14);
                r.encode(e);
            }
            Reply::SessionStatus(s) => {
                e.u8(15);
                e.opt(s.as_ref(), |e, x| x.encode(e));
            }
            Reply::Disks(v) => {
                e.u8(16);
                // Elements are nested parts so a later version can append fields to each disk.
                e.list(v, |e, x| e.nested(|e| x.encode(e)));
            }
            Reply::ShellEnd(end) => {
                e.u8(17);
                end.encode(e);
            }
        }
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => Reply::Unit,
            1 => Reply::Entries(d.list(Entry::decode)?),
            2 => Reply::Entry(Entry::decode(d)?),
            3 => Reply::FileInfo(FileInfo::decode(d)?),
            4 => Reply::Content(FileContent::decode(d)?),
            5 => Reply::Bytes(d.bytes()?),
            6 => Reply::Chunk(Chunk::decode(d)?),
            7 => Reply::Appended(Appended::decode(d)?),
            8 => Reply::Sample(SystemSample::decode(d)?),
            9 => Reply::Processes(d.list(ProcessInfo::decode)?),
            10 => Reply::TreeReport(TreeReport::decode(d)?),
            11 => Reply::Done { bytes: d.u64()? },
            12 => Reply::Sessions(d.list(SessionInfo::decode)?),
            13 => Reply::Pid(d.u32()?),
            14 => Reply::SessionEnd(EndReason::decode(d)?),
            15 => Reply::SessionStatus(d.opt(DaemonStatus::decode)?),
            16 => Reply::Disks(d.list(|d| d.nested(DiskUsage::decode))?),
            17 => Reply::ShellEnd(crate::pipe::StreamEnd::decode(d)?),
            t => {
                return Err(DecodeError::UnknownTag {
                    what: "reply",
                    tag: t.into(),
                });
            }
        })
    }
}

/// Intermediate message of a stream request.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// The stream is running (the starting call can return).
    Started,
    /// A change in a watched path.
    FsEvent(FsEvent),
    /// An event of a followed file.
    Follow(FollowEvent),
    /// One chunk of a file.
    Bytes(Vec<u8>),
    /// One measurement of the system values.
    Sample(SystemSample),
    /// First item of a `SESSION_ATTACH` stream.
    SessionStarted(AttachStart),
    /// Output of a session from absolute offset `offset`.
    SessionOutput {
        /// Offset of the first byte of `bytes` in the output of the session, counted from its start.
        offset: u64,
        /// The output bytes.
        bytes: Vec<u8>,
    },
    /// The shell of the attached session ended.
    SessionExited {
        /// Exit code; `None` if the shell ended by a signal.
        code: Option<i32>,
        /// Name of the signal (`HUP`, `KILL`); `None` if it ended by itself.
        signal: Option<String>,
    },
    /// Output of a `SHELL_STREAM` stream (one chunk, raw bytes).
    ShellData {
        /// Standard output or standard error.
        channel: crate::pipe::Channel,
        /// The output bytes.
        bytes: Vec<u8>,
    },
}

impl Wire for Item {
    fn encode(&self, e: &mut Encoder) {
        match self {
            Item::Started => e.u8(0),
            Item::FsEvent(x) => {
                e.u8(1);
                x.encode(e);
            }
            Item::Follow(x) => {
                e.u8(2);
                x.encode(e);
            }
            Item::Bytes(b) => {
                e.u8(3);
                e.bytes(b);
            }
            Item::Sample(x) => {
                e.u8(4);
                x.encode(e);
            }
            Item::SessionStarted(x) => {
                e.u8(5);
                x.encode(e);
            }
            Item::SessionOutput { offset, bytes } => {
                e.u8(6);
                e.u64(*offset);
                e.bytes(bytes);
            }
            Item::SessionExited { code, signal } => {
                e.u8(7);
                e.opt(code.as_ref(), |e, c| e.i32(*c));
                e.opt_str(signal.as_deref());
            }
            Item::ShellData { channel, bytes } => {
                e.u8(8);
                e.u8(channel.code());
                e.bytes(bytes);
            }
        }
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            0 => Item::Started,
            1 => Item::FsEvent(FsEvent::decode(d)?),
            2 => Item::Follow(FollowEvent::decode(d)?),
            3 => Item::Bytes(d.bytes()?),
            4 => Item::Sample(SystemSample::decode(d)?),
            5 => Item::SessionStarted(AttachStart::decode(d)?),
            6 => Item::SessionOutput {
                offset: d.u64()?,
                bytes: d.bytes()?,
            },
            7 => Item::SessionExited {
                code: d.opt(Decoder::i32)?,
                signal: d.opt_str()?,
            },
            8 => {
                let c = d.u8()?;
                Item::ShellData {
                    channel: crate::pipe::Channel::from_code(c).ok_or(DecodeError::UnknownTag {
                        what: "stream channel",
                        tag: c.into(),
                    })?,
                    bytes: d.bytes()?,
                }
            }
            t => {
                return Err(DecodeError::UnknownTag {
                    what: "item",
                    tag: t.into(),
                });
            }
        })
    }
}

/// Error of a remote request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// File operation failed (kind, path, detail as produced by the helper's `FileSystem`).
    Fs(FsError),
    /// System operation failed.
    Sys(SysError),
    /// The helper does not know or offer this operation.
    Unsupported(String),
    /// The request was cancelled.
    Cancelled,
    /// The request could not be decoded or makes no sense.
    BadRequest(String),
    /// The message would exceed the receiver's size limit.
    TooLarge(String),
    /// Too many requests in flight.
    Busy,
    /// Unexpected failure in the helper.
    Internal(String),
    /// A durable-session operation failed.
    Session(SessionError),
    /// Local only (never on the wire): the connection is closed.
    Disconnected(String),
}

impl RemoteError {
    /// As a `tangram-fs` error for `path` (kinds of `Fs` are kept; protocol errors become `Other` with a text).
    pub fn into_fs(self, path: &str) -> FsError {
        use tangram_fs::ErrorKind as K;
        match self {
            RemoteError::Fs(e) => e,
            RemoteError::Unsupported(w) => FsError::new(K::Unsupported, path, w),
            RemoteError::TooLarge(w) => FsError::new(K::TooLarge, path, w),
            RemoteError::Disconnected(w) => FsError::new(K::Disconnected, path, w),
            RemoteError::Sys(e) => FsError::new(K::Other, path, e.to_string()),
            other => FsError::new(K::Other, path, other.to_string()),
        }
    }

    /// As a `tangram-sys` error (kinds of `Sys` are kept).
    pub fn into_sys(self) -> SysError {
        use tangram_sys::ErrorKind as K;
        match self {
            RemoteError::Sys(e) => e,
            RemoteError::Unsupported(w) => SysError::new(K::Unsupported, w),
            RemoteError::Disconnected(w) => SysError::new(K::Disconnected, w),
            other => SysError::new(K::Other, other.to_string()),
        }
    }

    /// Nearest `std::io::ErrorKind`.
    pub fn io_kind(&self) -> std::io::ErrorKind {
        use std::io::ErrorKind as I;
        match self {
            RemoteError::Fs(e) => {
                use tangram_fs::ErrorKind as K;
                match e.kind() {
                    K::NotFound => I::NotFound,
                    K::PermissionDenied => I::PermissionDenied,
                    K::AlreadyExists => I::AlreadyExists,
                    K::NotADirectory => I::NotADirectory,
                    K::IsADirectory => I::IsADirectory,
                    K::ReadOnly => I::ReadOnlyFilesystem,
                    K::TooLarge => I::FileTooLarge,
                    K::NotText => I::InvalidData,
                    K::InvalidPath => I::InvalidInput,
                    K::Unsupported => I::Unsupported,
                    K::NotEmpty => I::DirectoryNotEmpty,
                    K::Disconnected => I::BrokenPipe,
                    K::Conflict | K::Other => I::Other,
                }
            }
            RemoteError::Sys(e) => {
                use tangram_sys::ErrorKind as K;
                match e.kind {
                    K::NotFound => I::NotFound,
                    K::PermissionDenied => I::PermissionDenied,
                    K::InvalidArgument => I::InvalidInput,
                    K::Unsupported => I::Unsupported,
                    K::Disconnected => I::BrokenPipe,
                    K::Other => I::Other,
                }
            }
            RemoteError::Unsupported(_) => I::Unsupported,
            RemoteError::Cancelled => I::Interrupted,
            RemoteError::BadRequest(_) => I::InvalidInput,
            RemoteError::TooLarge(_) => I::FileTooLarge,
            RemoteError::Busy => I::ResourceBusy,
            RemoteError::Internal(_) => I::Other,
            RemoteError::Disconnected(_) => I::BrokenPipe,
            RemoteError::Session(e) => match e.kind {
                crate::session::SessionErrorKind::NotFound => I::NotFound,
                crate::session::SessionErrorKind::AlreadyExists => I::AlreadyExists,
                crate::session::SessionErrorKind::Unsafe => I::PermissionDenied,
                _ => I::Other,
            },
        }
    }
}

impl fmt::Display for RemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RemoteError::Fs(e) => write!(f, "{e}"),
            RemoteError::Sys(e) => write!(f, "{e}"),
            RemoteError::Unsupported(w) => write!(f, "unsupported by helper: {w}"),
            RemoteError::Cancelled => f.write_str("cancelled"),
            RemoteError::BadRequest(w) => write!(f, "bad request: {w}"),
            RemoteError::TooLarge(w) => write!(f, "too large: {w}"),
            RemoteError::Busy => f.write_str("helper busy"),
            RemoteError::Internal(w) => write!(f, "helper error: {w}"),
            RemoteError::Disconnected(w) => write!(f, "disconnected: {w}"),
            RemoteError::Session(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RemoteError {}

impl From<RemoteError> for std::io::Error {
    fn from(e: RemoteError) -> Self {
        std::io::Error::new(e.io_kind(), e)
    }
}

impl Wire for RemoteError {
    fn encode(&self, e: &mut Encoder) {
        match self {
            RemoteError::Fs(x) => {
                e.u8(1);
                x.encode(e);
            }
            RemoteError::Sys(x) => {
                e.u8(2);
                x.encode(e);
            }
            RemoteError::Unsupported(w) => {
                e.u8(3);
                e.str(w);
            }
            RemoteError::Cancelled => e.u8(4),
            RemoteError::BadRequest(w) => {
                e.u8(5);
                e.str(w);
            }
            RemoteError::TooLarge(w) => {
                e.u8(6);
                e.str(w);
            }
            RemoteError::Busy => e.u8(7),
            RemoteError::Internal(w) => {
                e.u8(8);
                e.str(w);
            }
            // Never sent; encoded as an internal error should it ever be.
            RemoteError::Disconnected(w) => {
                e.u8(8);
                e.str(w);
            }
            RemoteError::Session(x) => {
                e.u8(9);
                x.encode(e);
            }
        }
    }
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        Ok(match d.u8()? {
            1 => RemoteError::Fs(FsError::decode(d)?),
            2 => RemoteError::Sys(SysError::decode(d)?),
            3 => RemoteError::Unsupported(d.str()?),
            4 => RemoteError::Cancelled,
            5 => RemoteError::BadRequest(d.str()?),
            6 => RemoteError::TooLarge(d.str()?),
            7 => RemoteError::Busy,
            8 => RemoteError::Internal(d.str()?),
            9 => RemoteError::Session(SessionError::decode(d)?),
            // A newer helper's error class: keep the connection, report it as internal.
            t => RemoteError::Internal(format!("unknown error class {t}")),
        })
    }
}

/// Final message of a request.
pub type Response = Result<Reply, RemoteError>;

/// Encode a response payload: status byte (0 ok, 1 error) + value.
pub fn encode_response(r: &Response) -> Vec<u8> {
    let mut e = Encoder::new();
    match r {
        Ok(rep) => {
            e.u8(0);
            rep.encode(&mut e);
        }
        Err(err) => {
            e.u8(1);
            err.encode(&mut e);
        }
    }
    e.into_bytes()
}

/// Reads a response: status byte 0 and a [`Reply`], or 1 and a [`RemoteError`].
pub fn decode_response(buf: &[u8]) -> DecodeResult<Response> {
    let mut d = Decoder::new(buf);
    match d.u8()? {
        0 => Ok(Ok(Reply::decode(&mut d)?)),
        1 => Ok(Err(RemoteError::decode(&mut d)?)),
        t => Err(DecodeError::UnknownTag {
            what: "response status",
            tag: t.into(),
        }),
    }
}

/// Payload of a `CREDIT` frame: number of additional chunks the helper may send.
pub fn encode_credit(n: u32) -> Vec<u8> {
    let mut e = Encoder::new();
    e.u32(n);
    e.into_bytes()
}

/// Reads the payload of a `CREDIT` frame: the number of additional chunks.
pub fn decode_credit(buf: &[u8]) -> DecodeResult<u32> {
    Decoder::new(buf).u32()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::codec::tests::{roundtrip, sample_entry};
    use std::time::{Duration, SystemTime};

    fn all_requests() -> Vec<Request> {
        let p = || "/tmp/ä".to_string();
        vec![
            Request::Ping,
            Request::ListDir { path: p() },
            Request::Stat { path: p() },
            Request::CreateDir { path: p() },
            Request::CreateFile { path: p() },
            Request::Rename {
                from: p(),
                to: "/b".into(),
            },
            Request::Trash { path: p() },
            Request::Remove { path: p() },
            Request::FileInfo { path: p() },
            Request::ReadFile {
                path: p(),
                max_bytes: 9,
            },
            Request::ReadBytes {
                path: p(),
                max_bytes: 10,
            },
            Request::WriteFile {
                path: p(),
                text: "t\n".into(),
                format: TextFormat::default(),
                expected_modified: Some(SystemTime::now()),
            },
            Request::ReadTail {
                path: p(),
                max_lines: 3,
                max_bytes: 4,
            },
            Request::ReadAppended {
                path: p(),
                offset: 5,
                max_bytes: 6,
            },
            Request::ReadRange {
                path: p(),
                offset: 7,
                max_len: 8,
            },
            Request::ReadText {
                path: p(),
                max_bytes: 10,
                encoding: Some(tangram_fs::Encoding::Iso8859_15),
                raw: true,
            },
            Request::Watch { path: p() },
            Request::follow(&p(), FollowOptions::default()),
            Request::ReadStream {
                path: p(),
                max_bytes: 1,
                chunk: 2,
                window: 3,
            },
            Request::WriteOpen {
                token: 9,
                path: p(),
                mode: Some(0o755),
            },
            Request::WriteChunk {
                token: 9,
                offset: 1 << 40,
                data: vec![0, 1, 2, 255],
            },
            Request::WriteCommit {
                token: 9,
                size: 4,
                replace: true,
                modified: Some(
                    SystemTime::UNIX_EPOCH + Duration::from_nanos(1_600_000_000_123_456_789),
                ),
            },
            Request::WriteAbort { token: 9 },
            Request::Sample,
            Request::Processes,
            Request::Disks,
            Request::Terminate {
                pid: 5,
                signal: Signal::Kill,
            },
            Request::TerminateTree {
                pid: 6,
                signal: Signal::Hup,
            },
            Request::Subscribe {
                interval: Duration::from_millis(250),
            },
            Request::SessionList,
            Request::SessionStatus,
            Request::SessionCreate(CreateSession {
                id: "0".repeat(32),
                command: Some(vec!["/bin/sh".into(), "-c".into(), "top".into()]),
                cwd: Some("/tmp".into()),
                env: vec![("TERM".into(), "xterm-256color".into())],
                cols: 120,
                rows: 40,
                ring_limit: 2 << 20,
                orphan_timeout_s: Some(86_400),
            }),
            Request::SessionAttach(AttachSession {
                id: "2".repeat(32),
                from: Some(u64::MAX),
                cols: 80,
                rows: 24,
                window: 8,
                orphan_timeout_s: None,
            }),
            Request::SessionInput {
                id: "3".repeat(32),
                bytes: b"ls\r".to_vec(),
            },
            Request::SessionResize {
                id: "4".repeat(32),
                cols: 10,
                rows: 5,
            },
            Request::SessionClose { id: "5".repeat(32) },
            Request::SessionSecret {
                id: "6".repeat(32),
                secret: crate::session::SecretBytes::new(
                    b"not-a-real-one
"
                    .to_vec(),
                ),
                wait_ms: 5000,
            },
            Request::SessionSwitchSecret(crate::session::SwitchSecret {
                id: "7".repeat(32),
                secret: crate::session::SecretBytes::new(b"not-a-real-one\n".to_vec()),
                wait_ms: 5000,
                via: crate::switch::SwitchVia::Su,
                target: "oracle".into(),
                asker: "web".into(),
            }),
            Request::ShellStream {
                stream: u64::MAX,
                window: 8,
            },
            Request::ShellAck { event: u64::MAX },
        ]
    }

    #[test]
    fn session_create_without_optionals_roundtrips() {
        roundtrip(&Request::SessionCreate(CreateSession {
            id: "1".repeat(32),
            command: None,
            cwd: None,
            env: Vec::new(),
            cols: 1,
            rows: 1,
            ring_limit: 0,
            orphan_timeout_s: None,
        }));
    }

    #[test]
    fn session_requests_are_routed_as_such() {
        for r in all_requests() {
            let session = matches!(
                r,
                Request::SessionList
                    | Request::SessionCreate(_)
                    | Request::SessionAttach(_)
                    | Request::SessionInput { .. }
                    | Request::SessionResize { .. }
                    | Request::SessionClose { .. }
                    | Request::SessionStatus
                    | Request::SessionSecret { .. }
                    | Request::SessionSwitchSecret(_)
            );
            assert_eq!(r.is_session(), session, "{r:?}");
        }
        assert!(
            Request::SessionAttach(AttachSession {
                id: String::new(),
                from: None,
                cols: 0,
                rows: 0,
                window: 0,
                orphan_timeout_s: None
            })
            .is_stream()
        );
    }

    #[test]
    fn session_replies_items_and_errors_roundtrip() {
        use crate::session::{SessionErrorKind, SessionState};
        for r in [
            Ok(Reply::Sessions(vec![SessionInfo {
                id: "a".repeat(32),
                state: SessionState::Running,
                attached: false,
                pid: 1,
                command: "-zsh".into(),
                created: SystemTime::UNIX_EPOCH,
                detached_since: None,
                cols: 80,
                rows: 24,
                written: 5,
                oldest: 0,
            }])),
            Ok(Reply::Pid(42)),
            Ok(Reply::SessionStatus(None)),
            Ok(Reply::SessionStatus(Some(crate::session::DaemonStatus {
                pid: 9,
                sessions: 2,
                version: 1,
            }))),
            Ok(Reply::SessionEnd(EndReason::Detached)),
            Ok(Reply::SessionEnd(EndReason::TakenOver)),
            Ok(Reply::SessionEnd(EndReason::Exited)),
            Ok(Reply::SessionEnd(EndReason::Closed)),
            Err(RemoteError::Session(SessionError::new(
                SessionErrorKind::NotFound,
                "no session",
            ))),
        ] {
            assert_eq!(decode_response(&encode_response(&r)).unwrap(), r);
        }
        for i in [
            Item::SessionStarted(AttachStart {
                written: 1,
                oldest: 0,
                start: 0,
                gap: false,
                modes: Vec::new(),
            }),
            Item::SessionOutput {
                offset: 9,
                bytes: b"\x1b[0m".to_vec(),
            },
            Item::SessionExited {
                code: Some(7),
                signal: None,
            },
            Item::SessionExited {
                code: None,
                signal: Some("KILL".into()),
            },
        ] {
            roundtrip(&i);
        }
    }

    #[test]
    fn welcome_of_an_older_helper_has_no_session_fields() {
        let w = Welcome {
            version: 1,
            helper_version: "0".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            path_style: PathStyle::Posix,
            home: None,
            pid: 1,
            capabilities: vec![caps::SESSION.into()],
            max_message: 64,
            session_daemon_version: Some("0.0.0".into()),
            session_warning: Some(crate::session::WARN_KILL_USER_PROCESSES.into()),
        };
        roundtrip(&w);
        // An older helper ends after `max_message`.
        let mut b = w.to_bytes();
        b.truncate(b.len() - (2 + 5) - (2 + crate::session::WARN_KILL_USER_PROCESSES.len()));
        let old = Welcome::from_bytes(&b).unwrap();
        assert_eq!(old.session_daemon_version, None);
        assert_eq!(old.session_warning, None);
        assert_eq!(old.max_message, 64);
    }

    #[test]
    fn requests_roundtrip_with_distinct_codes() {
        let mut codes = std::collections::HashSet::new();
        for r in all_requests() {
            assert!(codes.insert(r.op()), "duplicate op {:#x}", r.op());
            roundtrip(&r);
        }
        roundtrip(&Request::ReadText {
            path: "/x".into(),
            max_bytes: 9,
            encoding: None,
            raw: false,
        });
        roundtrip(&Request::WriteFile {
            path: "/x".into(),
            text: "\u{2400}".into(),
            format: TextFormat {
                encoding: tangram_fs::Encoding::Windows1252,
                raw: true,
                ..TextFormat::default()
            },
            expected_modified: None,
        });
    }

    #[test]
    fn unknown_op_is_reported_as_such() {
        let mut e = Encoder::new();
        e.u16(0xfe);
        e.str("future");
        assert_eq!(
            Request::from_bytes(&e.into_bytes()),
            Err(DecodeError::UnknownTag {
                what: "op",
                tag: 0xfe
            })
        );
    }

    #[test]
    fn trailing_bytes_are_ignored() {
        let mut b = Request::Stat { path: "/x".into() }.to_bytes();
        b.extend_from_slice(&[1, 2, 3]);
        assert_eq!(
            Request::from_bytes(&b).unwrap(),
            Request::Stat { path: "/x".into() }
        );
    }

    #[test]
    fn replies_items_and_errors_roundtrip() {
        for r in [
            Ok(Reply::Unit),
            Ok(Reply::Entries(vec![sample_entry(), sample_entry()])),
            Ok(Reply::Bytes(vec![0, 255])),
            Ok(Reply::Done { bytes: 77 }),
            Ok(Reply::TreeReport(TreeReport::default())),
            Ok(Reply::Disks(vec![
                tangram_sys::DiskUsage {
                    mount: "C:\\".into(),
                    fs_type: "NTFS".into(),
                    label: "System".into(),
                    total: 10,
                    used: 4,
                    free: 6,
                    ..tangram_sys::DiskUsage::default()
                },
                tangram_sys::DiskUsage {
                    mount: "Z:\\".into(),
                    network: true,
                    state: tangram_sys::DiskState::Unreachable,
                    ..tangram_sys::DiskUsage::default()
                },
            ])),
            Ok(Reply::Disks(vec![])),
            Err(RemoteError::Fs(FsError::new(
                tangram_fs::ErrorKind::Conflict,
                "/a",
                "changed",
            ))),
            Err(RemoteError::Sys(SysError::new(
                tangram_sys::ErrorKind::InvalidArgument,
                "pid 0",
            ))),
            Err(RemoteError::Unsupported("op 0x81".into())),
            Err(RemoteError::Cancelled),
            Err(RemoteError::BadRequest("x".into())),
            Err(RemoteError::TooLarge("y".into())),
            Err(RemoteError::Busy),
            Err(RemoteError::Internal("z".into())),
        ] {
            let b = encode_response(&r);
            assert_eq!(decode_response(&b).unwrap(), r);
        }
        assert!(decode_response(&[2]).is_err());
        assert_eq!(
            decode_response(&[1, 99]).unwrap(),
            Err(RemoteError::Internal("unknown error class 99".into()))
        );
        for it in [
            Item::Started,
            Item::Bytes(vec![1; 10]),
            Item::Follow(FollowEvent::Rotated),
            Item::FsEvent(FsEvent {
                kind: tangram_fs::ChangeKind::Created,
                paths: vec!["/n".into()],
            }),
        ] {
            roundtrip(&it);
        }
        assert_eq!(decode_credit(&encode_credit(12)).unwrap(), 12);
    }

    /// The keepalive at the end of `HELLO` is optional in both directions.
    #[test]
    fn hello_keepalive_is_compatible() {
        let new = Hello {
            min_version: 1,
            max_version: 1,
            client_version: "0.2.0".into(),
            max_message: 1 << 28,
            keepalive: Some(HelloKeepalive {
                interval: Duration::from_millis(1500),
                idle_limit: Duration::from_secs(9),
            }),
            accepts: Vec::new(),
        };
        let bytes = new.to_bytes();
        // An older client ends after `max_message`: no keepalive, the helper waits for the end of input.
        let mut old = bytes.clone();
        // Two varints of two bytes each, then the empty list `accepts` (one byte).
        old.truncate(old.len() - 2 * 2 - 1);
        let o = Hello::from_bytes(&old).unwrap();
        assert_eq!(o.keepalive, None);
        assert_eq!(o.max_message, 1 << 28);
        // An older helper reads only the first four fields and ignores the rest (bytes at the end).
        struct OldHello {
            max_message: u64,
        }
        impl Wire for OldHello {
            fn encode(&self, _e: &mut Encoder) {}
            fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
                d.u16()?;
                d.u16()?;
                d.str()?;
                Ok(Self {
                    max_message: d.u64()?,
                })
            }
        }
        assert_eq!(OldHello::from_bytes(&bytes).unwrap().max_message, 1 << 28);
        // Zero means "none".
        let mut none = new.clone();
        none.keepalive = None;
        assert_eq!(Hello::from_bytes(&none.to_bytes()).unwrap().keepalive, None);
    }

    /// `accepts` after the keepalive: absent in older clients, ignored by older helpers.
    #[test]
    fn hello_accepts_is_compatible() {
        let new = Hello {
            min_version: 1,
            max_version: 2,
            client_version: "0.2.0".into(),
            max_message: 1 << 28,
            keepalive: None,
            accepts: vec![caps::SHELL_STREAM.into()],
        };
        let bytes = new.to_bytes();
        assert_eq!(Hello::from_bytes(&bytes).unwrap(), new);
        let mut old = new.clone();
        old.accepts.clear();
        let mut older = old.to_bytes();
        older.pop();
        let o = Hello::from_bytes(&older).unwrap();
        assert!(o.accepts.is_empty());
        assert_eq!(o.keepalive, None);
    }

    #[test]
    fn handshake_messages_and_negotiation() {
        roundtrip(&Hello {
            min_version: 1,
            max_version: 3,
            client_version: "0.1.0".into(),
            max_message: 1 << 28,
            keepalive: None,
            accepts: Vec::new(),
        });
        roundtrip(&Hello {
            min_version: 1,
            max_version: 1,
            client_version: "0.2.0".into(),
            max_message: 1 << 28,
            keepalive: Some(HelloKeepalive {
                interval: Duration::from_secs(15),
                idle_limit: Duration::from_secs(180),
            }),
            accepts: vec!["x".into()],
        });
        roundtrip(&Welcome {
            version: 1,
            helper_version: "0.1.0".into(),
            os: "linux".into(),
            arch: "aarch64".into(),
            path_style: PathStyle::Posix,
            home: Some("/home/u".into()),
            pid: 42,
            capabilities: vec![caps::FS.into(), caps::SYS.into()],
            max_message: 1 << 26,
            session_daemon_version: None,
            session_warning: None,
        });
        roundtrip(&Reject {
            min_version: 2,
            max_version: 4,
            helper_version: "9".into(),
            message: "too old".into(),
        });
        assert_eq!(negotiate(1, 1, 1, 1), Some(1));
        assert_eq!(negotiate(1, 5, 2, 3), Some(3));
        assert_eq!(negotiate(3, 5, 1, 4), Some(4));
        assert_eq!(negotiate(2, 2, 3, 4), None);
        assert_eq!(negotiate(5, 6, 1, 4), None);
    }

    #[test]
    fn error_mapping() {
        let e = RemoteError::Fs(FsError::new(tangram_fs::ErrorKind::NotFound, "/a", ""));
        assert_eq!(e.io_kind(), std::io::ErrorKind::NotFound);
        assert_eq!(e.into_fs("/b").kind(), tangram_fs::ErrorKind::NotFound);
        let d = RemoteError::Disconnected("eof".into());
        assert_eq!(d.io_kind(), std::io::ErrorKind::BrokenPipe);
        let fe = d.clone().into_fs("/c");
        assert_eq!(
            (fe.kind(), fe.path(), fe.detail()),
            (tangram_fs::ErrorKind::Disconnected, "/c", "eof")
        );
        assert_eq!(d.into_sys().kind, tangram_sys::ErrorKind::Disconnected);
        assert_eq!(
            RemoteError::Unsupported("x".into()).into_sys().kind,
            tangram_sys::ErrorKind::Unsupported
        );
        let io: std::io::Error = RemoteError::Busy.into();
        assert_eq!(io.kind(), std::io::ErrorKind::ResourceBusy);
    }
}
