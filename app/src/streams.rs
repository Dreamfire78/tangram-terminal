//! Output streams of `tt view` between their arrival and their block: a local `tt`
//! (`ipc`, [`TangramApp::open_local_stream`]) or a remote one through the helper
//! ([`TangramApp::open_remote_stream`]). Reading starts at once (the command does not wait for
//! the block); its view takes the feed by its key (`StreamTab::live`).
//!
//! The stream shows as a tab of the file block of its connection (this machine, or the SSH
//! connection of a remote shell), routed like `tt view` of a file (`editblock.rs`): the file
//! block focused last, else a new file block next to the active block.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_layout::{BlockSpec, OpenFile, RunAs, Source, StreamTab};
use tangram_proto::pipe::StreamKind;
use tangram_remote::TargetShell;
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

/// The file block of one stream tab on the stream's connection (`live`: its waiting feed). `run_as`: the user of the
/// remote shell, if it is not the login user.
fn stream_spec(
    title: String,
    kind: StreamKind,
    connection: Option<String>,
    run_as: Option<RunAs>,
    live: u64,
) -> Option<BlockSpec> {
    let source = connection
        .clone()
        .map_or(Source::Local, Source::remote)
        .with_run_as(run_as);
    let tab = OpenFile::stream(StreamTab {
        title,
        command: kind == StreamKind::Command,
        connection,
        live,
    });
    BlockSpec::file_block(vec![tab], 0, source)
}

impl TangramApp {
    fn new_feed(&self) -> Arc<Feed> {
        let rules = Arc::new(RuleSet::new(&self.config.log_view.rules));
        Feed::new(rules, Arc::clone(&self.waker))
    }

    /// A tab for the stream of `feed` in the file block of its connection (see the module docs).
    fn queue_stream(
        &mut self,
        feed: Arc<Feed>,
        kind: StreamKind,
        title: String,
        connection: Option<String>,
        run_as: Option<RunAs>,
    ) {
        let live = self.streams.add(feed, Instant::now());
        if let Some(spec) = stream_spec(title, kind, connection, run_as, live) {
            self.queue_spec_routed(spec);
        }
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
        self.queue_stream(feed, kind, title, None, None);
    }

    /// The same in a remote shell: the helper of `key` announced stream `stream`, or the one of the shell `target`
    /// (`tt sudo` / `tt su`); the data is only there.
    pub(crate) fn open_remote_stream(
        &mut self,
        key: &ConnectionKey,
        stream: u64,
        kind: StreamKind,
        title: String,
        target: Option<&TargetShell>,
    ) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        let name = self.helper_name(key);
        let feed = self.new_feed();
        let f = Arc::clone(&feed);
        let (key, shell) = (key.clone(), target.map(|t| t.id));
        let started = std::thread::Builder::new()
            .name("tangram-stream".into())
            .spawn(move || {
                let conn = |wait| match shell {
                    Some(id) => helpers.target_connection(&key, id, wait),
                    None => helpers.connection(&key, wait).ok(),
                };
                stream::read_remote(conn, stream, f);
            });
        if started.is_err() {
            return;
        }
        let run_as = target.map(|t| crate::view::remote_app::block_run_as(&t.run_as));
        self.queue_stream(feed, kind, title, Some(name), run_as);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_go_to_a_file_block_of_their_connection() {
        let spec = stream_spec(
            "ping x".into(),
            StreamKind::Command,
            Some("web".into()),
            None,
            4,
        )
        .unwrap();
        assert_eq!(spec.source(), Some(&Source::remote("web")));
        let (file, source) = crate::editblock::single_file(&spec).unwrap();
        assert_eq!(source, Source::remote("web"));
        let s = file.stream.unwrap();
        assert_eq!(
            (s.title.as_str(), s.command, s.connection.as_deref(), s.live),
            ("ping x", true, Some("web"), 4)
        );
        let pipe = stream_spec(String::new(), StreamKind::Pipe, None, None, 5).unwrap();
        assert_eq!(pipe.source(), Some(&Source::Local));
        let (file, _) = crate::editblock::single_file(&pipe).unwrap();
        assert!(file.is_stream() && !file.stream.unwrap().command);
        // From a shell of another user: beside that user's files, not among those of the login user.
        let root = RunAs::new("root", tangram_layout::Via::Sudo);
        let spec = stream_spec(
            String::new(),
            StreamKind::Pipe,
            Some("web".into()),
            Some(root.clone()),
            6,
        )
        .unwrap();
        assert_eq!(spec.source().and_then(Source::run_as), Some(&root));
    }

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
