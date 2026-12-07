//! Remote helper protocol.
//!
//! * `wire`: explicit binary encoding (varints, length-prefixed strings), `codec`: wire forms of the `tangram-fs` /
//!   `tangram-sys` types, `msg`: handshake, requests, replies, stream items and errors.
//! * `frame`: length-prefixed frames with a size limit, fragmentation, reassembly and the writer thread
//!   (`Outbox`) that interleaves large messages with small ones.
//! * `client`: `Connection` over any `Read`/`Write` pair (SSH exec channel, pipes of a child process) and the
//!   blocking trait implementations `RemoteFs` (`tangram_fs::FileSystem`) and `RemoteSystem`
//!   (`tangram_sys::SystemSource`). Like the local implementations they block; run them on worker threads.
//!
//! The helper side (server loop) lives in the `tangram-helper` crate.

pub mod client;
pub mod codec;
pub mod frame;
pub mod handshake;
pub mod keepalive;
pub mod msg;
pub mod pipe;
pub mod session;
pub mod shell;
pub mod wire;

pub use client::{
    ClientOptions, ConnectError, Connection, EventSink, HELPER_NO_ENCODINGS, HELPER_TOO_OLD,
    HandshakeFault, RemoteFs, RemoteFsOptions, RemoteSystem, StreamHandle, StreamMsg,
};
pub use handshake::{HANDSHAKE_TIMEOUT, TransportControl, TransportExit};
pub use keepalive::KeepaliveOptions;
pub use msg::{
    Hello, HelloKeepalive, Item, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, PathStyle, Reject,
    RemoteError, Reply, Request, Response, Welcome, caps, op,
};
pub use session::{
    AttachSession, AttachStart, CreateSession, EndReason, SecretBytes, SessionError,
    SessionErrorKind, SessionInfo, SessionState,
};
