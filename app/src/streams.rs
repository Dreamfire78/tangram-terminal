//! Output streams of `tt view` between their arrival and their block: a local `tt`
//! (`ipc`, [`TangramApp::open_local_stream`]) or a remote one through the helper
//! ([`TangramApp::open_remote_stream`]). Reading starts at once (the command does not wait for
//! the block); the new log block takes the feed by its key (`BlockSpec::Stream::live`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_layout::BlockSpec;
use tangram_proto::pipe::StreamKind;
use tangram_ssh::ConnectionKey;

use crate::app::TangramApp;
use crate::view::log::rules::RuleSet;
use crate::view::log::stream::{self, Feed, StreamConn};

/// A feed no block took in this time is closed (its `tt` ends): the block was never made.
const UNCLAIMED: Duration = Duration::from_secs(30);

/// Feeds waiting for their block.
#[derive(Default)]
pub(crate) struct PendingStreams {
    feeds: HashMap<u64, (Arc<Feed>, Instant)>,
    next: u64,
}

impl PendingStreams {
    /// A key for a new stream (never 0: that is "no stream", e.g. after a restart).
    fn add(&mut self, feed: Arc<Feed>, now: Instant) -> u64 {
        self.next += 1;
        self.feeds.insert(self.next, (feed, now));
        self.next
    }

    fn take(&mut self, live: u64) -> Option<Arc<Feed>> {
        self.feeds.remove(&live).map(|(f, _)| f)
    }

    /// Closes feeds no block took in time.
    fn expire(&mut self, now: Instant) {
        self.feeds.retain(|_, (feed, at)| {
            let keep = now.duration_since(*at) < UNCLAIMED;
            if !keep {
                feed.close();
            }
            keep
        });
    }
}

impl TangramApp {
    fn new_feed(&self) -> Arc<Feed> {
        let rules = Arc::new(RuleSet::new(&self.config.log_view.rules));
        Feed::new(rules, Arc::clone(&self.waker))
    }

    /// A block for the stream of `feed` next to the active block.
    fn queue_stream(
        &mut self,
        feed: Arc<Feed>,
        kind: StreamKind,
        title: String,
        connection: Option<String>,
    ) {
        let live = self.streams.add(feed, Instant::now());
        self.queue_spec(BlockSpec::stream(
            title,
            kind == StreamKind::Command,
            connection,
            live,
        ));
    }

    /// The feed of a stream block being made; `None`: gone (restored after a restart).
    pub(crate) fn take_stream_feed(&mut self, live: u64) -> Option<Arc<Feed>> {
        if live == 0 {
            return None;
        }
        self.streams.take(live)
    }

    /// Closes the feeds whose block never came.
    pub(crate) fn expire_streams(&mut self) {
        self.streams.expire(Instant::now());
    }

    /// `befehl | tt view` / `tt view -- befehl` of a local shell: its connection was accepted.
    pub(crate) fn open_local_stream(
        &mut self,
        conn: Box<dyn StreamConn>,
        kind: StreamKind,
        title: String,
    ) {
        let feed = self.new_feed();
        let f = Arc::clone(&feed);
        let started = std::thread::Builder::new()
            .name("tangram-stream".into())
            .spawn(move || stream::read_local(conn, f));
        if started.is_err() {
            // The connection went with the closure: `tt` sees its end.
            return;
        }
        self.queue_stream(feed, kind, title, None);
    }

    /// The same in a remote shell: the helper of `key` announced stream `stream`.
    pub(crate) fn open_remote_stream(
        &mut self,
        key: &ConnectionKey,
        stream: u64,
        kind: StreamKind,
        title: String,
    ) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        let name = self.helper_name(key);
        let feed = self.new_feed();
        let f = Arc::clone(&feed);
        let key = key.clone();
        let started = std::thread::Builder::new()
            .name("tangram-stream".into())
            .spawn(move || {
                stream::read_remote(|wait| helpers.connection(&key, wait).ok(), stream, f);
            });
        if started.is_err() {
            return;
        }
        self.queue_stream(feed, kind, title, Some(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feeds_wait_for_their_block_for_a_while() {
        let mut p = PendingStreams::default();
        let t0 = Instant::now();
        let feed = || Feed::new(Arc::new(RuleSet::new(&[])), Arc::new(|| {}));
        let (a, b) = (feed(), feed());
        let ka = p.add(a.clone(), t0);
        let kb = p.add(b.clone(), t0);
        assert!(ka != 0 && kb != 0 && ka != kb);
        assert!(p.take(ka).is_some());
        assert!(p.take(ka).is_none(), "taken once");
        p.expire(t0 + UNCLAIMED);
        assert!(b.is_closed(), "never claimed: closed");
        assert!(!a.is_closed());
        assert!(p.take(kb).is_none());
    }
}
