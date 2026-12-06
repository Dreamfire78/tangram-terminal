//! D-Bus access for the Linux integrations (the file dialog portal, logind's sleep signal).
//!
//! Nothing here runs on the UI thread or at start-up: every user starts a thread of its own and drives its
//! work with [`block_on`], a small single-threaded runtime that lives exactly as long as that work. That keeps
//! zbus's background tasks (which need a runtime) out of the program's other threads, and a missing or hanging
//! bus can only stall the thread that asked. Connecting has a time limit ([`CONNECT_LIMIT`]).

use std::future::Future;
use std::time::Duration;

use zbus::connection::Builder;
use zbus::{Connection, MatchRule, MessageStream};

/// How long connecting to a bus may take (the bus daemon answers at once; this only guards a hung socket).
pub(crate) const CONNECT_LIMIT: Duration = Duration::from_secs(5);

/// Which bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bus {
    Session,
    System,
}

/// Runs `fut` to completion on a fresh single-threaded runtime of the calling thread; `None` if no runtime
/// could be built.
pub(crate) fn block_on<F: Future>(fut: F) -> Option<F::Output> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    Some(rt.block_on(fut))
}

/// Connects to the bus, with a time limit. Errors are returned as text for the protocol only.
pub(crate) async fn connect(bus: Bus) -> Result<Connection, String> {
    let builder = match bus {
        Bus::Session => Builder::session(),
        Bus::System => Builder::system(),
    };
    match tokio::time::timeout(CONNECT_LIMIT, builder.build()).await {
        Ok(c) => c.map_err(|e| e.to_string()),
        Err(_) => Err("timed out".to_owned()),
    }
}

/// A stream of the signals `interface.member` (any sender and path); the match rule is registered with the
/// bus when this returns, so no signal sent after that is missed.
pub(crate) async fn signals(
    conn: &Connection,
    interface: &'static str,
    member: &'static str,
) -> Result<MessageStream, String> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(interface)
        .member(member)
        .build()
        .map_err(|e| e.to_string())?;
    MessageStream::for_match_rule(rule, conn, std::num::NonZeroUsize::new(16))
        .await
        .map_err(|e| e.to_string())
}
