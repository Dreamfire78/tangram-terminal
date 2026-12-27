//! Server side of the remote helper protocol: reads requests from a byte stream (stdin of the helper
//! process) and answers them with any `tangram_fs::FileSystem` and `tangram_sys::SystemSource` (in the binary: the local
//! implementations). The read loop only decodes and dispatches; every request runs on its own thread, so
//! `CANCEL` and `CREDIT` are processed while long operations block. All output goes through one writer thread.

#![warn(missing_docs)]

pub mod durable;
pub mod tt;

mod dispatch;
mod serve;
mod streams;

pub use serve::serve;

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tangram_fs::{
    CommitOptions, ErrorKind, FileSystem, FileWriter, FollowOptions, FsError, WriteOptions,
};
use tangram_proto::frame::{
    self, CLIENT_MAGIC, DEFAULT_FRAGMENT, FrameError, HELPER_MAGIC, Kind, MAX_FRAME, Message,
    MessageReader, Outbox,
};
use tangram_proto::keepalive::{self, Activity, Counting, Watch};
use tangram_proto::msg::{decode_credit, encode_response};
use tangram_proto::wire::{DecodeError, Wire};
use tangram_proto::{
    Hello, Item, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, Reject, RemoteError, Reply, Request,
    Response, Welcome, caps,
};
use tangram_sys::SystemSource;

/// Durable sessions of a helper: how it reaches the session daemon, and what it tells the program.
#[derive(Clone)]
pub struct SessionSupport {
    /// How the helper reaches the session daemon.
    pub connector: Arc<dyn durable::router::DaemonConnector>,
    /// Version of a daemon already running (announced in `WELCOME`).
    pub daemon_version: Option<String>,
    /// Why sessions may not survive a logout (`WELCOME.session_warning`).
    pub warning: Option<String>,
    /// Environment of this helper (the SSH login), put under the program's entries of a `CREATE`.
    pub base_env: Vec<(String, String)>,
}

impl fmt::Debug for SessionSupport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionSupport")
            .field("daemon_version", &self.daemon_version)
            .field("warning", &self.warning)
            .finish_non_exhaustive()
    }
}

/// Settings of a helper session.
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// Version string announced in the handshake.
    pub helper_version: String,
    /// Largest request accepted (reassembled).
    pub max_message: usize,
    /// Payload size of the fragments the helper writes.
    pub fragment: usize,
    /// Requests and streams running at the same time; more are answered with `Busy`.
    pub max_inflight: usize,
    /// How often stream threads look for a cancellation while waiting for events.
    pub poll: Duration,
    /// Durable sessions; `None`: the capability `session` is not offered.
    pub sessions: Option<SessionSupport>,
    /// Offer `tt` to the shells of the connection (Unix only): listen on a socket in `~/.tangram/run` and
    /// pass `tt view|edit` as `EVENT` messages. The binary turns this on; tests with fake file systems keep it off.
    pub shell_commands: bool,
    /// This connection is a bridge to the shell of another user (`tt sudo`): its `tt` outlives the connection.
    pub bridge: Option<Bridge>,
}

/// Called once per bridge: the way to the program, and `HELLO.accepts`.
pub type AttachBridge = Arc<dyn Fn(Outbox, &[String]) + Send + Sync>;

/// What a bridge connection shares with the shell behind it ([`tt::target`]).
#[derive(Clone)]
pub struct Bridge {
    /// Output streams of `tt view` in that shell.
    pub streams: Arc<tt::stream::Streams>,
    /// The handshake is done: the way to the program, and what the program takes (`HELLO.accepts`).
    pub attach: AttachBridge,
    /// The program got the event with this ID (`SHELL_ACK`).
    pub ack: Arc<dyn Fn(u64) + Send + Sync>,
}

impl fmt::Debug for Bridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bridge").finish_non_exhaustive()
    }
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            helper_version: env!("CARGO_PKG_VERSION").to_owned(),
            max_message: 64 << 20,
            fragment: DEFAULT_FRAGMENT,
            max_inflight: 256,
            poll: Duration::from_millis(50),
            sessions: None,
            shell_commands: false,
            bridge: None,
        }
    }
}

impl ServeOptions {
    /// Options of the elevated `--run-as` mode: files and system data only. No sessions (so
    /// no daemon lookup and nothing under `$HOME`), no `tt` socket, no shell commands.
    pub fn run_as() -> Self {
        Self::default()
    }
}

/// Why a session ended abnormally.
#[derive(Debug)]
pub enum ServeError {
    /// Transport error or corrupt stream.
    Frame(FrameError),
    /// The client speaks no common protocol version (a `REJECT` was sent).
    Rejected {
        /// Lowest protocol version the client speaks.
        client_min: u16,
        /// Highest protocol version the client speaks.
        client_max: u16,
    },
    /// The first message was not a valid `HELLO`.
    Handshake(String),
    /// Nothing arrived from the client for this long although it promised a keepalive: the connection
    /// was dropped silently. Ended like at the end of input.
    Idle(Duration),
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServeError::Frame(e) => write!(f, "{e}"),
            ServeError::Rejected {
                client_min,
                client_max,
            } => write!(
                f,
                "client speaks protocol {client_min}..={client_max}, helper {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}"
            ),
            ServeError::Handshake(m) => write!(f, "handshake failed: {m}"),
            ServeError::Idle(d) => write!(
                f,
                "no data from the program for {} s (connection lost?), ending",
                d.as_secs()
            ),
        }
    }
}

impl std::error::Error for ServeError {}

impl From<FrameError> for ServeError {
    fn from(e: FrameError) -> Self {
        ServeError::Frame(e)
    }
}

impl From<io::Error> for ServeError {
    fn from(e: io::Error) -> Self {
        ServeError::Frame(FrameError::Io(e))
    }
}

/// Capabilities this helper offers.
pub fn capabilities() -> Vec<String> {
    [
        caps::FS,
        caps::FS_WATCH,
        caps::FS_FOLLOW,
        caps::FS_READ_STREAM,
        caps::FS_WRITE_STREAM,
        caps::FS_ENCODINGS,
        caps::SYS,
        caps::SYS_SUBSCRIBE,
        caps::SYS_DISKS,
        caps::SYS_BOOT,
    ]
    .iter()
    .map(|c| (*c).to_owned())
    .collect()
}

/// Capabilities of a session with these options (`shell.commands`, `shell.stream` and `shell.switch` only where
/// `tt` is offered, `shell.ack` only over a bridge).
pub fn capabilities_for(opts: &ServeOptions) -> Vec<String> {
    let mut caps = capabilities();
    if (opts.shell_commands || opts.bridge.is_some()) && cfg!(unix) {
        caps.push(caps::SHELL_COMMANDS.to_owned());
        caps.push(caps::SHELL_STREAM.to_owned());
        caps.push(caps::SHELL_SWITCH.to_owned());
    }
    if opts.bridge.is_some() {
        caps.push(caps::SHELL_ACK.to_owned());
    }
    caps
}
