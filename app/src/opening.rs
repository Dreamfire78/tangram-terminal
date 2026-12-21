//! Where a newly opened block appears: next to the active block (the one it was opened from),
//! splitting it like Alt+D, beside it or below it when it is narrow ([`split_direction`]), and
//! focused. The same for the widgets, shortcuts, block menu, app menu, the connection list (Alt+G),
//! files opened in a directory block and `tangram view`.
//!
//! If the window is the slim window of a detached block, the block goes to the tab the
//! detached block came from (or, without it, to the main window); in a settings tab it goes to
//! the last active tab with blocks of the same window. [`target`] decides (pure, tested);
//! [`TangramApp::open_beside`] carries it out. A target in another window is queued there
//! (`WinState::pending_open`) and runs in that window's frame, with its sizes.
//!
//! The view blocks opened here (widgets, shortcuts, `tangram view`, "Verzeichnis hier öffnen")
//! show this machine (`Source::Local`). In M5 an SSH block hands its connection on as
//! the source in `TangramApp::source_for_new_block` (`view/host.rs`); nothing here changes then.

use eframe::egui::Rect;
use tangram_layout::{BlockId, BlockSpec, Direction, Session, TabId, WindowId};

use tangram_i18n::t;

use crate::app::{GAP, NoticeSource, TangramApp, to_layout};
use crate::opentabs::OpenJob;
use crate::render::Metrics;

/// Where a new block goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub window: WindowId,
    /// `None`: the window has no tab for blocks; a new tab is made.
    pub tab: Option<TabId>,
    /// The block to split (the active block of the tab); `None`: the tab is empty.
    pub beside: Option<BlockId>,
}

/// The target for a block opened while window `from` is active. `last_tab` gives the last
/// active tab with blocks of a window (remembered by the UI), `recent` the normal windows from
/// the most recently focused one on.
pub(crate) fn target(
    session: &Session,
    from: WindowId,
    last_tab: &dyn Fn(WindowId) -> Option<TabId>,
    recent: &[WindowId],
) -> Option<Target> {
    let w = session.window(from)?;
    if w.is_detached() {
        // Back to the tab the block came from, if it is still there.
        if let Some(origin) = w.detached.and_then(|d| d.origin)
            && let Some(win) = session.window_of_tab(origin)
            && session.tab(origin).is_some_and(|t| t.holds_blocks())
            && !session.window(win).is_some_and(|w| w.is_detached())
        {
            return Some(in_tab(session, win, origin));
        }
        let main = recent
            .iter()
            .copied()
            .chain(session.windows.iter().map(|w| w.id))
            .find(|id| session.window(*id).is_some_and(|w| !w.is_detached()))?;
        return in_window(session, main, last_tab);
    }
    in_window(session, from, last_tab)
}

/// The active tab of a normal window, or its last active tab with blocks, or its first one.
fn in_window(
    session: &Session,
    win: WindowId,
    last_tab: &dyn Fn(WindowId) -> Option<TabId>,
) -> Option<Target> {
    let w = session.window(win)?;
    let holds = |t: TabId| w.tab(t).is_some_and(|t| t.holds_blocks());
    let tab = w
        .active_tab
        .filter(|t| holds(*t))
        .or_else(|| last_tab(win).filter(|t| holds(*t)))
        .or_else(|| w.tabs.iter().find(|t| t.holds_blocks()).map(|t| t.id));
    match tab {
        Some(t) => Some(in_tab(session, win, t)),
        None => Some(Target {
            window: win,
            tab: None,
            beside: None,
        }),
    }
}

/// The side a new block takes next to a block with the rectangle `r`: beside it (right), or below it
/// when the block is narrow, that is taller than wide. The same rule for every way of opening a
/// block, so that the user can tell where it lands.
pub(crate) fn split_direction(r: tangram_layout::Rect) -> Direction {
    if r.w >= r.h {
        Direction::Right
    } else {
        Direction::Down
    }
}

/// The block a new block in `tab` splits and the side it takes: the active (focused) block of the
/// tab, measured in `area` (the real layout, also while a block is magnified). `None`: the tab has
/// no active block (or no blocks); the block then goes where there is most room.
pub(crate) fn beside_active(
    session: &Session,
    tab: TabId,
    area: tangram_layout::Rect,
    gap: f32,
) -> Option<(BlockId, Direction)> {
    let t = session.tab(tab)?;
    let active = t.focused.filter(|b| t.contains(*b))?;
    Some((active, split_side(session, tab, active, area, gap)?))
}

/// The side a new block takes next to `block` of `tab` ([`split_direction`] of its rectangle in
/// `area`); `None` if the block is not in the tab.
fn split_side(
    session: &Session,
    tab: TabId,
    block: BlockId,
    area: tangram_layout::Rect,
    gap: f32,
) -> Option<Direction> {
    let (rects, _) = session.tab(tab)?.layout.compute(area, gap);
    let (_, r) = rects.into_iter().find(|(b, _)| *b == block)?;
    Some(split_direction(r))
}

fn in_tab(session: &Session, win: WindowId, tab: TabId) -> Target {
    let beside = session
        .tab(tab)
        .and_then(|t| t.focused.filter(|b| t.contains(*b)));
    Target {
        window: win,
        tab: Some(tab),
        beside,
    }
}

impl TangramApp {
    /// Normal windows, the most recently focused first.
    pub(crate) fn recent_windows(&self) -> Vec<WindowId> {
        let mut v: Vec<(WindowId, Option<std::time::Instant>)> = self
            .session
            .windows
            .iter()
            .filter(|w| !w.is_detached())
            .filter_map(|w| self.win_state(w.id).map(|s| (w.id, s.focus_time)))
            .collect();
        v.sort_by_key(|w| std::cmp::Reverse(w.1));
        v.into_iter().map(|(id, _)| id).collect()
    }

    /// Opens `spec` as a new block next to the active block (see the module docs) and focuses
    /// it. Runs in the frame of window `self.win`; `area`, `m`, `ppp` are its sizes. Where blocks open in
    /// tabs (`opentabs.rs`) it goes to the tab of its connection instead. The new block, if it opened now:
    /// not in another window, not while the question for the tab is open.
    pub(crate) fn open_beside(
        &mut self,
        spec: BlockSpec,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<BlockId> {
        self.open_beside_job(spec.into(), area, m, ppp)
    }

    /// [`Self::open_beside`] for a job: what follows the block waits with it (another window, the tab question).
    pub(crate) fn open_beside_job(
        &mut self,
        job: OpenJob,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<BlockId> {
        self.open_beside_with(job, true, area, m, ppp)
    }

    /// Like [`Self::open_beside`] without "open in tabs": the user chose the place.
    pub(crate) fn open_beside_here(
        &mut self,
        spec: BlockSpec,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<BlockId> {
        self.open_beside_with(spec.into(), false, area, m, ppp)
    }

    fn open_beside_with(
        &mut self,
        job: OpenJob,
        tab_rule: bool,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<BlockId> {
        let recent = self.recent_windows();
        let last = |w: WindowId| self.win_state(w).and_then(|s| s.last_blocks_tab);
        let Some(t) = target(&self.session, self.win.id, &last, &recent) else {
            self.drop_follow(&job.follow);
            return None;
        };
        if t.window != self.win.id {
            // Another window: its own frame opens the block (with its sizes) and shows it.
            if let Some(ws) = self.win_state_mut(t.window) {
                if tab_rule {
                    ws.pending_open.push(job);
                } else {
                    ws.pending_place.push(job.spec);
                }
                ws.bring_to_front = true;
            }
            (self.waker)();
            return None;
        }
        let OpenJob { spec, follow } = if tab_rule {
            match self.open_by_tab_rule(job, area, m, ppp) {
                crate::opentabs::ByRule::Done(opened) => return opened,
                crate::opentabs::ByRule::NotApplied(job) => *job,
            }
        } else {
            job
        };
        let created = match t.tab {
            Some(tab) => {
                self.activate_tab(tab);
                self.add_beside(tab, t.beside, spec, area)
            }
            None => self
                .session
                .add_tab(t.window, None, spec, true)
                .map(|(_, b)| b),
        };
        match created {
            Ok(id) => {
                let size = self.size_of_block(id, area, m, ppp);
                self.spawn_block(id, size);
                if let Some(tab) = self.tab_mut() {
                    let _ = tab.focus(id);
                }
                self.win.scroll_to_active = true;
                self.apply_follow(id, &follow);
                Some(id)
            }
            Err(e) => {
                self.notify(NoticeSource::Files, true, t::app::block_open_failed(e));
                self.drop_follow(&follow);
                None
            }
        }
    }

    /// Adds `spec` to `tab` of this window next to its active block ([`beside_active`]); a tab
    /// without an active block gets it where there is most room. `area` is the block area of this
    /// window. Does not start or focus the block.
    pub(crate) fn add_beside_active(
        &mut self,
        tab: TabId,
        spec: BlockSpec,
        area: Rect,
    ) -> Result<BlockId, tangram_layout::SessionError> {
        let active = beside_active(&self.session, tab, to_layout(area), GAP).map(|(b, _)| b);
        self.add_beside(tab, active, spec, area)
    }

    /// Adds `spec` to `tab` next to block `beside` (beside it, below a narrow one); without it, or
    /// if it is not in the tab, where there is most room.
    fn add_beside(
        &mut self,
        tab: TabId,
        beside: Option<BlockId>,
        spec: BlockSpec,
        area: Rect,
    ) -> Result<BlockId, tangram_layout::SessionError> {
        let side = beside
            .and_then(|b| split_side(&self.session, tab, b, to_layout(area), GAP).map(|d| (b, d)));
        match side {
            Some((b, dir)) => self.session.split_block(b, dir, spec),
            None => self
                .session
                .add_block_balanced(tab, spec, to_layout(area), GAP),
        }
    }

    fn activate_tab(&mut self, tab: TabId) {
        if let Some(w) = self.session.window_mut(self.win.id)
            && w.active_tab != Some(tab)
        {
            let _ = w.activate(tab);
            self.win.scroll_to_active = true;
        }
    }

    /// Blocks queued for this window (`tangram view`, or opened from a detached window) and a
    /// request to come to the front; end of the window's frame.
    pub(crate) fn run_pending_open(
        &mut self,
        ctx: &eframe::egui::Context,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        // A tab was chosen for these: no "open in tabs".
        for spec in std::mem::take(&mut self.win.pending_place) {
            self.open_beside_here(spec, area, m, ppp);
        }
        // Files for a file block of their connection (`tt edit`, `tangram view`).
        for spec in std::mem::take(&mut self.win.pending_route) {
            self.open_routed(spec, area, m, ppp);
        }
        // One question at a time: what waits behind it stays queued.
        let mut queue = std::mem::take(&mut self.win.pending_open).into_iter();
        while self.win.open_choice.is_none()
            && let Some(job) = queue.next()
        {
            self.open_beside_job(job, area, m, ppp);
        }
        self.win.pending_open.extend(queue);
        if std::mem::take(&mut self.win.bring_to_front) {
            use eframe::egui::ViewportCommand;
            if self.win.minimized {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            }
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    /// Requests of `tangram view` that arrived: each goes to the most recently focused
    /// window (start of the root frame, all windows are in `other_windows`).
    pub(crate) fn poll_open_requests(&mut self) {
        let mut reqs = Vec::new();
        if let Some(s) = &self.ipc {
            while let Some(r) = s.try_recv() {
                reqs.push(r);
            }
        }
        for r in reqs {
            match r {
                crate::ipc::Command::Open(r) => self.queue_open_request(&r),
                crate::ipc::Command::Activate => self.activate_main_window(),
                crate::ipc::Command::NewWindow => self.new_window_from_start(),
                crate::ipc::Command::Stream(s) => {
                    self.open_local_stream(s.conn, s.kind, s.title);
                }
            }
        }
        self.expire_streams();
    }

    /// A directory block for `path` (checked with `ipc::check_path`) next to the active block.
    /// A network path from anywhere but a typed command asks first: the block shows the
    /// question instead of the listing (`view/netask.rs`); nothing touches the path before.
    pub(crate) fn open_directory_from(
        &mut self,
        path: String,
        origin: crate::ipc::Origin,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        if crate::ipc::needs_question(origin, crate::ipc::is_network_path(&path)) {
            self.net_questions.push(path.clone());
        }
        // The mark stays until the view is created, also in another window's frame (opened
        // from a detached window). If the block never opens, the next directory block for
        // the same path asks too: the careful side.
        self.open_beside(BlockSpec::directory(path), area, m, ppp);
    }

    /// Whether the directory view about to be created for `path` must ask first; the mark is
    /// used once (`create_view`).
    pub(crate) fn take_net_question(&mut self, path: &str) -> bool {
        let found = self.net_questions.iter().position(|p| p == path);
        found.map(|i| self.net_questions.remove(i)).is_some()
    }

    /// Marks the view blocks of a restored session that show a network path of this machine
    /// (directory, file, log, a file or log over a directory, the tabs of a file block): each
    /// shows the question first (`view/netask.rs`), nothing touches the path before the answer.
    /// A path typed by the user opens without it (`open_directory_from`).
    pub(crate) fn ask_for_restored_network_blocks(&mut self) {
        let network = crate::ipc::is_network_path;
        for id in restored_network_blocks(&self.session, &network) {
            self.blocks
                .set_net_ask(id, crate::view::netask::NetAskFrom::Saved);
        }
    }

    /// The main window (not a detached one) the user worked in last; `None` without any.
    fn last_main_window(&self) -> Option<tangram_layout::WindowId> {
        let mains: Vec<_> = self
            .session
            .windows
            .iter()
            .filter(|w| !w.is_detached())
            .map(|w| w.id)
            .collect();
        let focused = mains
            .iter()
            .filter_map(|&id| {
                self.win_state(id)
                    .and_then(|s| s.focus_time)
                    .map(|t| (id, t))
            })
            .max_by_key(|(_, t)| *t)
            .map(|(id, _)| id);
        focused.or_else(|| mains.first().copied())
    }

    /// The program was started again (`window.second_start` = focus): the last active
    /// main window comes to the front, also from minimized; without one a new window opens.
    pub(crate) fn activate_main_window(&mut self) {
        match self.last_main_window() {
            Some(w) => {
                if let Some(ws) = self.win_state_mut(w) {
                    ws.bring_to_front = true;
                }
            }
            None => self.new_window_from_start(),
        }
    }

    /// The program was started again (`window.second_start` = new-window): a new
    /// window as with "Neues Fenster", next to the last active main window, in front.
    pub(crate) fn new_window_from_start(&mut self) {
        let before: Vec<_> = self.session.windows.iter().map(|w| w.id).collect();
        let from = self.last_main_window();
        self.new_window(from);
        let new = self
            .session
            .windows
            .iter()
            .map(|w| w.id)
            .find(|id| !before.contains(id));
        if let Some(ws) = new.and_then(|id| self.win_state_mut(id)) {
            ws.bring_to_front = true;
        }
    }

    /// Queues a checked request in the most recently focused window (`open_beside` there).
    pub(crate) fn queue_open_request(&mut self, r: &crate::ipc::OpenRequest) {
        let cfg = &self.config.log_view;
        let spec = crate::ipc::spec_for(r, &|n, s| crate::view::log::is_log_file(n, s, cfg));
        self.queue_spec_routed(spec);
    }

    /// Queues a block for the most recently focused window (`open_beside` there; the block comes to
    /// the front); a file goes as a tab into a file block of its connection if there is one
    /// (`editblock.rs`).
    pub(crate) fn queue_spec_routed(&mut self, spec: BlockSpec) {
        self.queue_in_recent_window(|ws| ws.pending_route.push(spec));
    }

    fn queue_in_recent_window(&mut self, f: impl FnOnce(&mut crate::window::WinState)) {
        // The window the user worked in last, also a detached one: its frame sends the block
        // on to the origin tab like the other ways (`target`).
        let win = self
            .session
            .windows
            .iter()
            .filter_map(|w| self.win_state(w.id).map(|s| (w.id, s.focus_time)))
            .max_by_key(|(_, t)| *t)
            .map(|(id, _)| id);
        if let Some(ws) = win.and_then(|w| self.win_state_mut(w)) {
            f(ws);
            ws.bring_to_front = true;
        }
    }
}

/// The blocks of `session` that show a network path of this machine ([`network_paths`]).
pub(crate) fn restored_network_blocks(
    session: &Session,
    network: &dyn Fn(&str) -> bool,
) -> Vec<BlockId> {
    session
        .windows
        .iter()
        .flat_map(|w| w.tabs.iter())
        .flat_map(|t| t.blocks())
        .filter(|id| {
            session
                .spec(*id)
                .is_some_and(|s| !network_paths(s, network).is_empty())
        })
        .collect()
}

/// The network paths (`network`, by the text and the drive table only) of this machine that the
/// views of `spec` would touch, each once, in the order the question names them: the shown
/// file or log first, then the directory below it; the tabs of a file block in tab order. A
/// remote block's path is an ordinary path there; terminals ask on their own (`netstart.rs`).
pub(crate) fn network_paths(spec: &BlockSpec, network: &dyn Fn(&str) -> bool) -> Vec<String> {
    fn collect<'a>(spec: &'a BlockSpec, all: &mut Vec<&'a str>) {
        use tangram_layout::Source;
        match spec {
            BlockSpec::Directory {
                path,
                source: Source::Local,
                ..
            } => all.push(path),
            BlockSpec::Log {
                path,
                source: Source::Local,
                below,
                ..
            } => {
                all.push(path);
                if let Some(b) = below {
                    collect(b, all);
                }
            }
            BlockSpec::File {
                file,
                source: Source::Local,
                below,
                tabs,
                ..
            } => {
                all.push(&file.path);
                all.extend(tabs.iter().map(|t| t.path.as_str()));
                if let Some(b) = below {
                    collect(b, all);
                }
            }
            _ => {}
        }
    }
    let mut all = Vec::new();
    collect(spec, &mut all);
    let mut out: Vec<String> = Vec::new();
    for p in all {
        if !p.is_empty() && network(p) && !out.iter().any(|o| o == p) {
            out.push(p.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::Session;

    fn term() -> BlockSpec {
        BlockSpec::terminal("")
    }

    #[test]
    fn a_new_block_goes_beside_and_below_a_narrow_one() {
        use tangram_layout::Rect as R;
        assert_eq!(
            split_direction(R::new(0.0, 0.0, 1200.0, 800.0)),
            Direction::Right
        );
        assert_eq!(
            split_direction(R::new(0.0, 0.0, 800.0, 800.0)),
            Direction::Right
        );
        assert_eq!(
            split_direction(R::new(0.0, 0.0, 600.0, 800.0)),
            Direction::Down
        );
    }

    #[test]
    fn new_blocks_split_the_active_block_not_the_largest() {
        let area = tangram_layout::Rect::new(0.0, 0.0, 1600.0, 900.0);
        let mut s = Session::new();
        let w = s.new_window(None, term());
        // Wide: beside it.
        assert_eq!(
            beside_active(&s, w.tab, area, 4.0),
            Some((w.block, Direction::Right))
        );
        // Two columns (each taller than wide): the active left block, though the right one was
        // split last and the balanced rule would take it.
        let right = s.split_block(w.block, Direction::Right, term()).unwrap();
        s.tab_mut(w.tab).unwrap().focus(w.block).unwrap();
        assert_eq!(
            beside_active(&s, w.tab, area, 4.0),
            Some((w.block, Direction::Down))
        );
        s.tab_mut(w.tab).unwrap().focus(right).unwrap();
        assert_eq!(
            beside_active(&s, w.tab, area, 4.0),
            Some((right, Direction::Down))
        );
        // While a block is magnified the real layout counts.
        s.tab_mut(w.tab)
            .unwrap()
            .set_magnified(Some(right))
            .unwrap();
        assert_eq!(
            beside_active(&s, w.tab, area, 4.0),
            Some((right, Direction::Down))
        );
        // An unknown tab has no active block.
        assert_eq!(beside_active(&s, TabId(999), area, 4.0), None);
    }

    #[test]
    fn a_block_for_an_empty_window_fills_its_empty_tab() {
        let mut s = Session::new();
        let (w, tab) = s.new_empty_window(None);
        let none = |_| None;
        // `tangram view` or Alt+N in a new window: the empty tab, nothing beside it.
        assert_eq!(
            target(&s, w, &none, &[]),
            Some(Target {
                window: w,
                tab: Some(tab),
                beside: None
            })
        );
        let area = tangram_layout::Rect::new(0.0, 0.0, 1000.0, 800.0);
        assert_eq!(beside_active(&s, tab, area, 4.0), None);
        let b = s.add_block_balanced(tab, term(), area, 4.0).unwrap();
        assert_eq!(s.window(w).unwrap().tabs.len(), 1);
        assert_eq!(s.tab(tab).and_then(|t| t.focused), Some(b));
    }

    #[test]
    fn next_to_the_active_block() {
        let mut s = Session::new();
        let w = s.new_window(None, term());
        let b2 = s.split_block(w.block, Direction::Right, term()).unwrap();
        let none = |_| None;
        let t = target(&s, w.window, &none, &[]).unwrap();
        assert_eq!(
            t,
            Target {
                window: w.window,
                tab: Some(w.tab),
                beside: Some(b2)
            },
            "the split block got the focus"
        );
        // An empty tab: no block to split.
        let (tab2, b3) = s.add_tab(w.window, None, term(), true).unwrap();
        s.close_block(b3).unwrap();
        let t = target(&s, w.window, &none, &[]).unwrap();
        assert_eq!((t.tab, t.beside), (Some(tab2), None));
    }

    #[test]
    fn settings_tab_uses_the_last_tab_with_blocks() {
        let mut s = Session::new();
        let w = s.new_window(None, term());
        let (tab2, b2) = s.add_tab(w.window, None, term(), true).unwrap();
        let (settings, _) = s.open_settings_tab(w.window, "Einstellungen").unwrap();
        assert_eq!(s.window(w.window).unwrap().active_tab, Some(settings));
        let last = |_| Some(tab2);
        let t = target(&s, w.window, &last, &[]).unwrap();
        assert_eq!((t.tab, t.beside), (Some(tab2), Some(b2)));
        // Nothing remembered (e.g. after a restart): the first tab with blocks.
        let none = |_| None;
        let t = target(&s, w.window, &none, &[]).unwrap();
        assert_eq!((t.tab, t.beside), (Some(w.tab), Some(w.block)));
        // A remembered tab that is the settings tab itself does not count.
        let wrong = |_| Some(settings);
        assert_eq!(target(&s, w.window, &wrong, &[]).unwrap().tab, Some(w.tab));
    }

    #[test]
    fn a_window_with_only_the_settings_tab_gets_a_new_tab() {
        let mut s = Session::new();
        let w = s.new_window(None, term());
        s.open_settings_tab(w.window, "Einstellungen").unwrap();
        s.close_tab(w.tab).unwrap();
        let t = target(&s, w.window, &|_| None, &[]).unwrap();
        assert_eq!(
            t,
            Target {
                window: w.window,
                tab: None,
                beside: None
            }
        );
    }

    #[test]
    fn detached_blocks_open_in_their_origin_tab() {
        let mut s = Session::new();
        let main = s.new_window(None, term());
        let b2 = s.split_block(main.block, Direction::Right, term()).unwrap();
        let det = s.detach_block(b2).unwrap().window;
        let none = |_| None;
        let t = target(&s, det, &none, &[]).unwrap();
        assert_eq!(
            t,
            Target {
                window: main.window,
                tab: Some(main.tab),
                beside: Some(main.block)
            }
        );
        // The origin tab is gone: the most recently focused normal window.
        let other = s.new_window(None, term());
        s.close_window(main.window).unwrap();
        let t = target(&s, det, &none, &[other.window]).unwrap();
        assert_eq!(t.window, other.window);
        assert_eq!(t.beside, Some(other.block));
        // Without focus information: the first normal window.
        let t = target(&s, det, &none, &[det]).unwrap();
        assert_eq!(t.window, other.window);
    }

    #[test]
    fn restored_view_blocks_with_a_network_path_of_this_machine_ask() {
        use tangram_layout::{Direction, OpenFile, Source};
        let net = r"\\fake-test-server.invalid\share";
        let network = |p: &str| p.starts_with(r"\\");
        let mut s = Session::new();
        let first = s.new_window(None, BlockSpec::directory(net)).block;
        let log = BlockSpec::log(format!(r"{net}\app.log"));
        let file = BlockSpec::file(OpenFile::new(format!(r"{net}\a.txt")));
        let mut asking = vec![first];
        for (spec, asks) in [
            // Two blocks with the same path: each asks.
            (BlockSpec::directory(net), true),
            (log.clone(), true),
            (file.clone(), true),
            (BlockSpec::directory(r"C:\local"), false),
            (BlockSpec::directory(""), false),
            (
                BlockSpec::directory(net).with_source(Source::remote("srv")),
                false,
            ),
            (log.clone().with_source(Source::remote("srv")), false),
            (BlockSpec::log(r"C:\local\app.log"), false),
            (term(), false),
        ] {
            let id = s.split_block(first, Direction::Right, spec).expect("split");
            if asks {
                asking.push(id);
            }
        }
        let mut found = restored_network_blocks(&s, &network);
        found.sort();
        asking.sort();
        assert_eq!(found, asking);
        assert!(restored_network_blocks(&Session::new(), &network).is_empty());
    }

    #[test]
    fn the_question_names_each_network_path_of_a_block_once() {
        use tangram_layout::{OpenFile, Source};
        let net = r"\\srv\share";
        let network = |p: &str| p.starts_with(r"\\");
        let open = |p: &str| OpenFile::new(p.to_string());
        // A file over a network directory: the file first, then the directory.
        let mut over = BlockSpec::file(open(r"\\srv\share\a.txt"));
        if let BlockSpec::File { below, .. } = &mut over {
            *below = Some(Box::new(BlockSpec::directory(net)));
        }
        assert_eq!(
            network_paths(&over, &network),
            vec![r"\\srv\share\a.txt".to_string(), net.to_string()]
        );
        // A local log over a network directory asks for the directory.
        let mut log = BlockSpec::log(r"C:\x.log");
        if let BlockSpec::Log { below, .. } = &mut log {
            *below = Some(Box::new(BlockSpec::directory(net)));
        }
        assert_eq!(network_paths(&log, &network), vec![net.to_string()]);
        // File tabs: the network ones, each once, the shown one first.
        let tabs = vec![
            open(r"C:\local.txt"),
            open(r"\\srv\share\b.txt"),
            open(r"\\srv\share\a.txt"),
        ];
        let block = BlockSpec::file_block(tabs, 2, Source::Local).expect("tabs");
        assert_eq!(
            network_paths(&block, &network),
            vec![
                r"\\srv\share\a.txt".to_string(),
                r"\\srv\share\b.txt".to_string()
            ]
        );
        assert!(network_paths(&BlockSpec::directory(r"C:\x"), &network).is_empty());
    }
}
