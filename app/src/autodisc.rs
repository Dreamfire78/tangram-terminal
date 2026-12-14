//! SSH connections that no block uses any more are closed at once.
//!
//! - **Who uses a connection**: every open block of the session (all windows, docked or detached) whose terminal
//!   or remote view is on it, also a terminal that ended ("[Sitzung beendet]", Enter connects again) and a restored
//!   command block that waits for Enter. Not counted: the connections block, the status bar popup, the tree of
//!   sessions, durable sessions that run on the target without a block.
//! - **Holds**: work that needs the connection although no block shows it, so that it is never cut off half way:
//!   a block about to open (queued for a window's frame, a choice of the tab), a question of the connections block
//!   about this connection, a menu entry of the connection waiting for it and its helper, an open list of its
//!   durable sessions (`sessmanage.rs`), worker threads ([`Hold`]) and a
//!   durable session being ended by "Beenden" ([`AutoDisconnect::ending`]). The rule applies once they are done.
//! - **Background work**: file transfers that read from or write to the connection and the installation of its
//!   helper keep it open until they are done, however long that takes. The connections block shows such a
//!   connection ("kein Block · Übertragung läuft") and can cancel the work; "Trennen" still ends it at once.
//! - **When**: once per frame, after all windows ran their frame ([`AutoDisconnect::step`]). Moving a block or a
//!   tab (also into another window), detaching and docking keep the block and its terminal or view, so nothing
//!   ever counts as unused in between; a block that switches to another connection lets go of the old one.
//! - **How**: like "Trennen" (`SshManager::disconnect`): the helpers, run-as helpers and session links end with
//!   the connection (`helper_connection_state`); durable sessions keep running on the target.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tangram_layout::{BlockSpec, Connection};
use tangram_ssh::{ConnState, ConnectionKey};

use crate::app::TangramApp;
use crate::block::BlockView;
use crate::connview::{Background, ConfirmKind, Target};
use crate::tabchoice::OpenWhat;

/// A durable session being ended ("Beenden") keeps its connection at most this long (its worker needs at most
/// about 10 s: 5 s for the link and 5 s for the answer).
pub(crate) const ENDING_MAX: Duration = Duration::from_secs(15);

type Waker = Arc<dyn Fn() + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Connections that work in the background holds (shared with the worker threads).
#[derive(Clone, Default)]
pub(crate) struct Holds {
    inner: Arc<Mutex<BTreeMap<ConnectionKey, usize>>>,
}

impl Holds {
    /// Keeps connection `key` until the returned guard drops; then `waker` runs, so that the next frame applies
    /// the rule.
    pub fn hold(&self, key: &ConnectionKey, waker: Waker) -> Hold {
        *lock(&self.inner).entry(key.clone()).or_default() += 1;
        Hold {
            holds: self.clone(),
            key: key.clone(),
            waker,
        }
    }

    /// The connections held now.
    pub fn keys(&self) -> Vec<ConnectionKey> {
        lock(&self.inner).keys().cloned().collect()
    }
}

/// Keeps a connection while it lives (see [`Holds::hold`]).
pub(crate) struct Hold {
    holds: Holds,
    key: ConnectionKey,
    waker: Waker,
}

impl Drop for Hold {
    fn drop(&mut self) {
        {
            let mut m = lock(&self.holds.inner);
            if let Some(n) = m.get_mut(&self.key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&self.key);
                }
            }
        }
        (self.waker)();
    }
}

/// Something that keeps a connection while `busy` says so (at most [`ENDING_MAX`]).
struct Ending {
    key: ConnectionKey,
    busy: Box<dyn Fn() -> bool + Send>,
    since: Instant,
}

/// What [`AutoDisconnect::step`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Step {
    /// Live connections no one uses: close them now.
    pub close: Vec<ConnectionKey>,
    /// Connections closed here that a block uses again before they ended: connect them again once they ended
    /// (as "Neu verbinden" does), else the new block's shell would fail with the end of the old connection.
    pub reconnect: Vec<ConnectionKey>,
}

/// The rule and its state (one per program run).
#[derive(Default)]
pub(crate) struct AutoDisconnect {
    /// Worker threads that need a connection.
    pub holds: Holds,
    ending: Vec<Ending>,
    /// Connections this rule closed, until they are seen ended (not sent again every frame).
    closed: BTreeSet<ConnectionKey>,
}

impl AutoDisconnect {
    /// Connection `key` stays while `busy` returns `true`, at most [`ENDING_MAX`] from `now`.
    pub fn keep_while(
        &mut self,
        key: ConnectionKey,
        now: Instant,
        busy: impl Fn() -> bool + Send + 'static,
    ) {
        self.ending.push(Ending {
            key,
            busy: Box::new(busy),
            since: now,
        });
    }

    /// Whether connections closed here may still be ending (the next steps must see them go).
    pub fn has_closed(&self) -> bool {
        !self.closed.is_empty()
    }

    /// One frame: `live` are the connections that are up or coming up, `used` those that blocks or questions use
    /// now. Adds the holds; returns what to close and what to connect again.
    pub fn step(
        &mut self,
        live: &BTreeSet<ConnectionKey>,
        mut used: BTreeSet<ConnectionKey>,
        now: Instant,
    ) -> Step {
        self.ending
            .retain(|e| now.saturating_duration_since(e.since) < ENDING_MAX && (e.busy)());
        used.extend(self.ending.iter().map(|e| e.key.clone()));
        used.extend(self.holds.keys());
        // Ended (or forgotten): the rule may close it again next time.
        self.closed.retain(|k| live.contains(k));
        let mut step = Step::default();
        for k in live {
            if used.contains(k) {
                if self.closed.remove(k) {
                    step.reconnect.push(k.clone());
                }
            } else if self.closed.insert(k.clone()) {
                step.close.push(k.clone());
            }
        }
        step
    }
}

/// Adds the live connections that background work keeps open (`busy`: transfers on it, its helper being installed)
/// to those in `used`, however long the work takes.
pub(crate) fn add_background(
    live: &BTreeSet<ConnectionKey>,
    used: &mut BTreeSet<ConnectionKey>,
    busy: impl Fn(&ConnectionKey) -> bool,
) {
    for k in live {
        if !used.contains(k) && busy(k) {
            used.insert(k.clone());
        }
    }
}

// ----- the app's side ------------------------------------------------------------------------------------------

/// The SSH connection name of a block spec: a terminal on an SSH host, or a view of a remote source.
fn spec_connection(spec: &BlockSpec) -> Option<&str> {
    match spec {
        BlockSpec::Terminal {
            connection: Connection::Ssh { name },
            ..
        } => Some(name),
        other => other.source()?.remote_connection(),
    }
}

/// Resolves connection names to keys, each name once per frame.
struct Names<'a> {
    app: &'a TangramApp,
    seen: HashMap<String, Option<ConnectionKey>>,
}

impl Names<'_> {
    fn key(&mut self, name: &str) -> Option<ConnectionKey> {
        if let Some(k) = self.seen.get(name) {
            return k.clone();
        }
        let ssh_dir = self.app.ssh_dir();
        let k = self
            .app
            .config
            .connections
            .resolve_ssh(name)
            .ok()
            .map(|r| ConnectionKey::of(&crate::remote::host_params(&r, ssh_dir.as_ref())));
        self.seen.insert(name.to_owned(), k.clone());
        k
    }
}

/// How a block uses its SSH connection (one rule for the automatic disconnect, the connections block and
/// the question before "Trennen").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    /// Its terminal (also an ended one) or its remote view is on the connection.
    Live,
    /// Only its spec names the connection: a terminal without its SSH part yet (a restored command waiting for
    /// Enter). It holds the connection and counts as one of its blocks.
    Waiting,
}

/// The connection block `id` uses: its terminal, else its remote view, else (a terminal only) its spec.
pub(crate) fn block_use(
    terminal: Option<ConnectionKey>,
    view: impl FnOnce() -> Option<ConnectionKey>,
    is_terminal: bool,
    spec: impl FnOnce() -> Option<ConnectionKey>,
) -> Option<(ConnectionKey, Use)> {
    terminal
        .or_else(view)
        .map(|k| (k, Use::Live))
        .or_else(|| is_terminal.then(spec).flatten().map(|k| (k, Use::Waiting)))
}

/// The waiting blocks per connection, from the uses of all blocks.
pub(crate) fn waiting_counts(
    uses: impl IntoIterator<Item = (ConnectionKey, Use)>,
) -> BTreeMap<ConnectionKey, usize> {
    let mut out = BTreeMap::new();
    for (k, u) in uses {
        if u == Use::Waiting {
            *out.entry(k).or_insert(0) += 1;
        }
    }
    out
}

impl TangramApp {
    /// The connection every block of the session uses (all windows, docked or detached), by [`block_use`].
    fn connection_uses(&self, names: &mut Names<'_>) -> Vec<(ConnectionKey, Use)> {
        self.session
            .blocks
            .iter()
            .filter_map(|(id, spec)| {
                block_use(
                    self.blocks.get(id).and_then(BlockView::connection),
                    || self.view_connection(*id),
                    matches!(spec, BlockSpec::Terminal { .. }),
                    || spec_connection(spec).and_then(|n| names.key(n)),
                )
            })
            .collect()
    }

    /// Blocks that use a connection only by their spec (a restored command waiting for Enter), per connection.
    /// They count as blocks of the connection in the connections block and in the question before "Trennen", as
    /// they keep it from the automatic disconnect.
    pub(crate) fn waiting_blocks(&self) -> BTreeMap<ConnectionKey, usize> {
        let mut names = Names {
            app: self,
            seen: HashMap::new(),
        };
        waiting_counts(self.connection_uses(&mut names))
    }

    /// The connections that open blocks, blocks about to open and questions about a connection use now.
    fn connections_in_use(&self) -> BTreeSet<ConnectionKey> {
        let mut names = Names {
            app: self,
            seen: HashMap::new(),
        };
        // Every block of the session: its terminal or remote view; a terminal without its SSH part (a restored
        // command waiting for Enter) by its spec.
        let mut used: BTreeSet<ConnectionKey> = self
            .connection_uses(&mut names)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        // Blocks queued for a window's frame (opened from another window, a chosen tab).
        for ws in std::iter::once(&self.win).chain(self.windows.values()) {
            let queued = ws.pending_open.iter().map(|j| &j.spec);
            for spec in queued.chain(&ws.pending_place) {
                used.extend(spec_connection(spec).and_then(|n| names.key(n)));
            }
        }
        // Blocks that wait for the answer in which tab they open.
        for spec in self.open_choice_specs() {
            used.extend(spec_connection(spec).and_then(|n| names.key(n)));
        }
        // Questions and the choice of a tab in the connections blocks and the popup.
        for v in self.conn_views.values() {
            if let Some(c) = &v.confirm
                && let ConfirmKind::EndSession { key, .. }
                | ConfirmKind::RemoveHelper { key, .. }
                | ConfirmKind::EndAll { key, .. }
                | ConfirmKind::UpdateHelper { key, .. } = &c.kind
            {
                used.insert(key.clone());
            }
            // The list of the sessions of a connection keeps it until it is closed.
            if let Some(p) = &v.sessions {
                used.insert(p.key.clone());
            }
            match v.tab_choice.as_ref().map(|c| &c.what) {
                Some(OpenWhat::Session { key, .. }) => {
                    used.insert(key.clone());
                }
                Some(OpenWhat::Target(Target::Ssh { name, key })) => {
                    used.extend(key.clone().or_else(|| names.key(name)));
                }
                Some(OpenWhat::All { targets }) => {
                    for t in targets {
                        if let Target::Ssh { name, key } = t {
                            used.extend(key.clone().or_else(|| names.key(name)));
                        }
                    }
                }
                _ => {}
            }
        }
        // A menu entry of a connection waits for it and its helper before it shows or asks.
        if let Some(r) = &self.remote.tree.survey {
            used.insert(r.key.clone());
        }
        used
    }

    /// The background work on connection `key`: transfers on it and the installation of its helper.
    pub(crate) fn background_of(&self, key: &ConnectionKey) -> Background {
        Background {
            transfers: self.transfers.count_on(key),
            cancelled: !self.transfers.cancellable_on(key),
            installing: self
                .remote
                .helpers_if_running()
                .is_some_and(|h| h.state(key) == tangram_remote::HelperState::Installing),
        }
    }

    /// "Übertragung abbrechen" / "Installation abbrechen" in the connections block: the transfers on the connection
    /// are cancelled (each removes its half-written file, then the connection closes); with none, the installation
    /// of the helper ends with the connection, which no block uses.
    pub(crate) fn cancel_background(&mut self, key: &ConnectionKey) {
        let work = self.background_of(key);
        if work.transfers > 0 {
            self.transfers.cancel_on(key);
        } else if work.installing {
            self.remote.disconnect(key);
        }
    }

    /// Each frame, after all windows: closes the SSH connections no block uses any more.
    pub(crate) fn auto_disconnect(&mut self) {
        let live = self.remote.live_keys();
        if live.is_empty() && !self.remote.auto.has_closed() {
            return;
        }
        let mut used = self.connections_in_use();
        add_background(&live, &mut used, |k| self.background_of(k).any());
        let step = self.remote.auto.step(&live, used, Instant::now());
        for k in &step.close {
            self.remote.disconnect(k);
        }
        // A block uses it again before it ended: it connects again once it ended ("Neu verbinden"). Only while
        // its end is not seen yet: otherwise the new block made a new connection, and the mark would restart its
        // blocks at that connection's next end (e.g. a later "Trennen").
        for k in step.reconnect {
            if self.remote.states.get(&k).is_some_and(ConnState::is_live) {
                self.remote.reconnect_after.insert(k);
            }
        }
    }

    /// Keeps connection `key` while a worker thread holds the guard.
    pub(crate) fn hold_connection(&self, key: &ConnectionKey) -> Hold {
        self.remote.auto.holds.hold(key, Arc::clone(&self.waker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tangram_layout::{BlockId, Session, Source};

    fn key(host: &str) -> ConnectionKey {
        ConnectionKey::new(host, "u", host, 22)
    }

    fn set(keys: &[&ConnectionKey]) -> BTreeSet<ConnectionKey> {
        keys.iter().map(|k| (*k).clone()).collect()
    }

    fn ssh(name: &str) -> BlockSpec {
        let mut s = BlockSpec::terminal("");
        if let BlockSpec::Terminal { connection, .. } = &mut s {
            *connection = Connection::Ssh {
                name: name.to_owned(),
            };
        }
        s
    }

    /// What the app counts: the blocks of the session, each by its connection (here: from the spec, in the app
    /// from the block's terminal or view).
    fn used(s: &Session) -> BTreeSet<ConnectionKey> {
        s.blocks
            .values()
            .filter_map(|spec| match spec {
                BlockSpec::Terminal {
                    connection: Connection::Ssh { name },
                    ..
                } => Some(key(name)),
                other => other.source()?.remote_connection().map(key),
            })
            .collect()
    }

    fn area() -> tangram_layout::Rect {
        tangram_layout::Rect::new(0.0, 0.0, 800.0, 600.0)
    }

    fn noop() -> Waker {
        Arc::new(|| {})
    }

    #[test]
    fn the_last_block_closing_closes_the_connection_once() {
        let (a, b) = (key("a"), key("b"));
        let mut r = AutoDisconnect::default();
        let live = set(&[&a, &b]);
        let now = Instant::now();
        assert_eq!(r.step(&live, set(&[&a, &b]), now), Step::default());
        let s = r.step(&live, set(&[&b]), now);
        assert_eq!(s.close, vec![a.clone()]);
        // Not sent again while it is still ending.
        assert_eq!(r.step(&live, set(&[&b]), now), Step::default());
        // Ended: nothing to do; a later connection to it follows the rule again.
        assert_eq!(r.step(&set(&[&b]), set(&[&b]), now), Step::default());
        assert_eq!(r.step(&live, set(&[&b]), now).close, vec![a]);
    }

    #[test]
    fn a_connection_without_users_closes_also_without_a_transition() {
        // E.g. a block that opened and closed in the same frame ("verbunden, kein Block").
        let a = key("a");
        let mut r = AutoDisconnect::default();
        let s = r.step(&set(&[&a]), BTreeSet::new(), Instant::now());
        assert_eq!(s.close, vec![a]);
    }

    #[test]
    fn ended_connections_are_left_alone() {
        let a = key("a");
        let mut r = AutoDisconnect::default();
        // Not live (disconnected, or "[Sitzung beendet]" blocks still on it): nothing to close.
        assert_eq!(
            r.step(&BTreeSet::new(), set(&[&a]), Instant::now()),
            Step::default()
        );
        assert_eq!(
            r.step(&BTreeSet::new(), BTreeSet::new(), Instant::now()),
            Step::default()
        );
    }

    #[test]
    fn a_block_using_it_again_before_it_ended_reconnects() {
        let a = key("a");
        let mut r = AutoDisconnect::default();
        let live = set(&[&a]);
        let now = Instant::now();
        assert_eq!(r.step(&live, BTreeSet::new(), now).close, vec![a.clone()]);
        // New terminal on the same host while the old connection still ends.
        let s = r.step(&live, set(&[&a]), now);
        assert_eq!(s.reconnect, vec![a.clone()]);
        assert!(s.close.is_empty());
        assert_eq!(r.step(&live, set(&[&a]), now), Step::default());
    }

    #[test]
    fn holds_keep_the_connection_until_dropped() {
        let a = key("a");
        let mut r = AutoDisconnect::default();
        let live = set(&[&a]);
        let woke = Arc::new(AtomicUsize::new(0));
        let w = Arc::clone(&woke);
        let h1 = r
            .holds
            .hold(&a, Arc::new(move || _ = w.fetch_add(1, Ordering::SeqCst)));
        let h2 = r.holds.hold(&a, noop());
        let now = Instant::now();
        assert_eq!(r.step(&live, BTreeSet::new(), now), Step::default());
        drop(h1);
        assert_eq!(
            woke.load(Ordering::SeqCst),
            1,
            "the next frame applies the rule"
        );
        assert_eq!(r.step(&live, BTreeSet::new(), now), Step::default());
        drop(h2);
        assert_eq!(r.step(&live, BTreeSet::new(), now).close, vec![a]);
    }

    #[test]
    fn background_work_keeps_the_connection_until_it_is_done() {
        let (a, b) = (key("a"), key("b"));
        let mut r = AutoDisconnect::default();
        let live = set(&[&a, &b]);
        // Long after the last block closed: a transfer on `a` still runs, `b` has nothing.
        let later = Instant::now() + ENDING_MAX * 10;
        let frame = |r: &mut AutoDisconnect, busy: bool| {
            let mut used = BTreeSet::new();
            add_background(&live, &mut used, |k| busy && *k == a);
            r.step(&live, used, later)
        };
        assert_eq!(frame(&mut r, true).close, vec![b.clone()]);
        assert_eq!(frame(&mut r, true), Step::default());
        // Done (or cancelled and its half-written file removed): closed like any unused connection.
        assert_eq!(frame(&mut r, false).close, vec![a]);
    }

    #[test]
    fn a_durable_session_being_ended_keeps_its_connection_for_a_while() {
        let a = key("a");
        let mut r = AutoDisconnect::default();
        let live = set(&[&a]);
        let busy = Arc::new(AtomicBool::new(true));
        let b = Arc::clone(&busy);
        let t0 = Instant::now();
        r.keep_while(a.clone(), t0, move || b.load(Ordering::SeqCst));
        assert_eq!(r.step(&live, BTreeSet::new(), t0), Step::default());
        busy.store(false, Ordering::SeqCst);
        assert_eq!(r.step(&live, BTreeSet::new(), t0).close, vec![a.clone()]);
        // A worker that never ends does not keep the connection for ever.
        let mut r = AutoDisconnect::default();
        r.keep_while(a.clone(), t0, || true);
        assert_eq!(r.step(&live, BTreeSet::new(), t0), Step::default());
        let later = t0 + ENDING_MAX;
        assert_eq!(r.step(&live, BTreeSet::new(), later).close, vec![a]);
    }

    /// A session with two windows: window 1 has tab 1 (terminal on "a", system view on "a") and tab 2 (terminal
    /// on "b"); window 2 has a directory block on "a".
    fn two_windows() -> (Session, [BlockId; 4]) {
        let mut s = Session::new();
        let w1 = s.new_window(None, ssh("a"));
        let sys = s
            .add_block_balanced(
                w1.tab,
                BlockSpec::system().with_source(Source::remote("a")),
                area(),
                4.0,
            )
            .expect("add");
        let (_, tb) = s.add_tab(w1.window, None, ssh("b"), true).expect("tab");
        let w2 = s.new_window(
            None,
            BlockSpec::directory("/").with_source(Source::remote("a")),
        );
        (s, [w1.block, sys, tb, w2.block])
    }

    #[test]
    fn moving_detaching_and_docking_never_drop_a_connection() {
        let (a, b) = (key("a"), key("b"));
        let live = set(&[&a, &b]);
        let now = Instant::now();
        let (mut s, [term_a, sys_a, term_b, dir_a]) = two_windows();
        let mut r = AutoDisconnect::default();
        // Restored: all blocks are there in the first frame (`TangramApp::restore` starts them all at once).
        assert_eq!(r.step(&live, used(&s), now), Step::default());
        let check = |r: &mut AutoDisconnect, s: &Session| {
            assert_eq!(r.step(&live, used(s), now), Step::default());
        };
        // Detach the terminal into its own window, then dock it again.
        s.detach_block(term_a).expect("detach");
        check(&mut r, &s);
        let tab = s.locate_block(sys_a).map(|(_, t)| t);
        s.dock_block(term_a, tab, area(), 4.0).expect("dock");
        check(&mut r, &s);
        // Move a block into the tab of the other window; move a tab into a new window and back.
        let (w2, t2) = s.locate_block(dir_a).expect("dir");
        s.move_block_to_tab(sys_a, t2, area(), 4.0).expect("move");
        check(&mut r, &s);
        let (_, tb) = s.locate_block(term_b).expect("b");
        s.move_tab_to_new_window(tb).expect("new window");
        check(&mut r, &s);
        s.move_tab_to_window(tb, w2, 0).expect("back");
        check(&mut r, &s);
    }

    #[test]
    fn closing_blocks_tabs_and_windows_closes_the_unused_connection() {
        let (a, b) = (key("a"), key("b"));
        let live = set(&[&a, &b]);
        let now = Instant::now();
        let (mut s, [term_a, sys_a, term_b, dir_a]) = two_windows();
        let mut r = AutoDisconnect::default();
        assert_eq!(r.step(&live, used(&s), now), Step::default());
        // "a" is used in two windows: closing its blocks in window 1 keeps it.
        s.close_block(term_a).expect("close");
        s.close_block(sys_a).expect("close");
        assert_eq!(r.step(&live, used(&s), now), Step::default());
        // The tab with "b" goes: "b" closes.
        let (_, tb) = s.locate_block(term_b).expect("b");
        s.close_tab(tb).expect("tab");
        assert_eq!(r.step(&live, used(&s), now).close, vec![b]);
        // The other window goes: "a" closes.
        let (w2, _) = s.locate_block(dir_a).expect("dir");
        s.close_window(w2).expect("window");
        let step = r.step(&set(&[&a]), used(&s), now);
        assert_eq!(step.close, vec![a]);
    }

    #[test]
    fn a_block_switching_connections_lets_go_of_the_old_one() {
        let (a, b) = (key("a"), key("b"));
        let live = set(&[&a, &b]);
        let now = Instant::now();
        let mut s = Session::new();
        let w = s.new_window(None, ssh("a"));
        let mut r = AutoDisconnect::default();
        assert_eq!(r.step(&set(&[&a]), used(&s), now), Step::default());
        if let Some(spec) = s.spec_mut(w.block) {
            *spec = ssh("b");
        }
        assert_eq!(r.step(&live, used(&s), now).close, vec![a]);
    }

    /// One rule for every count. A terminal or view counts by its connection; a terminal without its SSH
    /// part (a restored command waiting for Enter) by its spec, as "waiting": it keeps the connection here and is
    /// a block of it in the connections block and the question before "Trennen" (`waiting_blocks`).
    #[test]
    fn a_block_waiting_for_enter_is_counted_the_same_everywhere() {
        let (a, b) = (key("a"), key("b"));
        let none = || None;
        // Terminal on its connection; a view; a waiting terminal; a view block without a link is not a terminal.
        let uses: Vec<(ConnectionKey, Use)> = [
            block_use(Some(a.clone()), none, true, || Some(b.clone())),
            block_use(None, || Some(a.clone()), false, || Some(b.clone())),
            block_use(None, none, true, || Some(b.clone())),
            block_use(None, none, false, || Some(b.clone())),
            block_use(None, none, true, none),
        ]
        .into_iter()
        .flatten()
        .collect();
        assert_eq!(
            uses,
            vec![
                (a.clone(), Use::Live),
                (a.clone(), Use::Live),
                (b.clone(), Use::Waiting)
            ]
        );
        // Kept by the automatic disconnect ...
        let used: BTreeSet<ConnectionKey> = uses.iter().map(|(k, _)| k.clone()).collect();
        let mut r = AutoDisconnect::default();
        assert_eq!(
            r.step(&set(&[&a, &b]), used, Instant::now()),
            Step::default()
        );
        // ... and counted as a block of `b` (the connections block adds it to the terminals, the question as well).
        let waiting = waiting_counts(uses);
        assert_eq!(waiting.get(&b), Some(&1));
        assert_eq!(waiting.get(&a), None);
    }
}
