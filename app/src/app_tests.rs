//! Tests of the whole app (AA-02): a [`TangramApp`] built with stand-ins, without a window, a GPU or processes
//! (`TangramApp::with_parts`). Local shells start in memory (`LocalStart::Memory`), the configuration and the state
//! live in a temporary folder, the waker does nothing; window frames are entered like the frame loop does
//! (`enter_window`/`leave_window`) but nothing is drawn.

use std::ops::{Deref, DerefMut};

use tangram_layout::Direction;
use tangram_ssh::HostParams;
use tangram_testutil::TestDir;

use super::*;
use crate::block::{LocalStart, MemoryStarts, SshView};
use crate::blockstate::ConnHost;
use crate::prompt::{DialogKind, Form};
use crate::remote::SshSlot;

/// An app with its temporary folder and the record of the shells it started.
struct TestApp {
    app: TangramApp,
    starts: MemoryStarts,
    // Dropped last: the app may still write its state there.
    dir: TestDir,
}

impl Deref for TestApp {
    type Target = TangramApp;
    fn deref(&self) -> &TangramApp {
        &self.app
    }
}

impl DerefMut for TestApp {
    fn deref_mut(&mut self) -> &mut TangramApp {
        &mut self.app
    }
}

/// A fresh app as at the first start: nothing saved, one window with one empty tab.
fn test_app() -> TestApp {
    test_app_with(None)
}

/// An app started with `saved` as the saved session (`None`: nothing saved).
fn test_app_with(saved: Option<&Session>) -> TestApp {
    let dir = TestDir::new("app");
    let paths = tangram_config::Paths::in_home(dir.path());
    if let Some(s) = saved {
        std::fs::create_dir_all(&paths.state_dir).expect("state folder");
        let json = serde_json::to_string(s).expect("session as JSON");
        std::fs::write(paths.state_dir.join("session.json"), json).expect("saved session");
    }
    let config = Config::load(&paths).expect("default configuration");
    let starts = MemoryStarts::default();
    let (mut app, restored) = TangramApp::with_parts(Parts {
        config,
        notices: Vec::new(),
        waker: Arc::new(|| {}),
        watcher: None,
        watch_error: None,
        clipboard: None,
        render_state: None,
        fonts: None,
        local_start: LocalStart::Memory(Arc::clone(&starts)),
    });
    app.start(restored, None);
    TestApp { app, starts, dir }
}

fn area() -> Rect {
    Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))
}

fn metrics() -> Metrics {
    Metrics {
        font_size: 14.0,
        cell_w: 8.0,
        cell_h: 16.0,
        font: None,
    }
}

impl TestApp {
    fn window_ids(&self) -> Vec<WindowId> {
        self.session.windows.iter().map(|w| w.id).collect()
    }

    fn first_window(&self) -> WindowId {
        self.window_ids()[0]
    }

    /// Runs `f` inside the frame of window `wid` (as the frame loop does, without drawing).
    fn in_frame<R>(&mut self, wid: WindowId, f: impl FnOnce(&mut TangramApp) -> R) -> R {
        assert!(self.app.enter_window(wid), "window {wid:?} has no state");
        let r = f(&mut self.app);
        self.app.leave_window(wid);
        r
    }

    /// Runs `action` in window `wid`.
    fn action(&mut self, wid: WindowId, action: Action) {
        self.in_frame(wid, |app| app.run_action(action, area(), &metrics(), 1.0));
    }

    /// The blocks of the active tab of window `wid`.
    fn active_blocks(&self, wid: WindowId) -> Vec<BlockId> {
        self.session
            .window(wid)
            .and_then(|w| w.active())
            .map(|t| t.blocks())
            .unwrap_or_default()
    }

    fn active_focus(&self, wid: WindowId) -> Option<BlockId> {
        self.session.window(wid)?.active()?.focused
    }

    /// Terminals close without the question "Programm läuft noch" (`window.confirm_close_terminal = never`): the
    /// in-memory shells have no process the app could look at, so they would count as busy.
    fn no_close_questions(&mut self) {
        self.app.config.settings.window.confirm_close_terminal =
            tangram_config::CloseTerminalGuard::Never;
    }

    fn started(&self) -> usize {
        crate::sync::lock(&self.starts).len()
    }

    /// Gives block `b` an entry in every per-block table the app keeps, so that a test can check that closing
    /// removes all of them.
    fn mark_everywhere(&mut self, b: BlockId) {
        let app = &mut self.app;
        app.blocks.put_secrets(
            ConnHost::Block(b),
            crate::connui::SecretsTab::new(ConnHost::Block(b)),
        );
        app.blocks.set_focus_rank(b, 7);
        app.blocks.set_net_start(b, block::StartChoice::Home);
        app.blocks.durable_ask_entry(b);
        app.blocks.set_pick(b, Default::default());
        app.saved.defer.insert(b);
        app.saved.held_history.insert(b, History::default());
        app.saved.held_restored.insert(b);
        app.foreign.quiet.insert(b);
        app.run_as_ui.auto_ask.insert(b);
        app.run_as_ui
            .pending_recent
            .insert(b, ("user".into(), "host".into()));
        app.reported_focus = Some(b);
        // One search and one mouse capture per window: the block marked last has them.
        for w in app.wins_mut() {
            w.search = Some(SearchBar::new(b));
            w.capture = Some(Capture::Select {
                block: b,
                start: (tangram_term::CellPos::new(0, 0), tangram_term::Side::Left),
                moved: false,
                clicks: 1,
            });
        }
    }

    /// The per-block tables that still mention block `b`.
    fn mentions(&self, b: BlockId) -> Vec<&'static str> {
        let app = &self.app;
        let checks: [(&'static str, bool); 20] = [
            // Structural: the block has no state left at all (`blockstate.rs`).
            ("block state", app.blocks.contains(b)),
            ("blocks", app.blocks.has_term(&b)),
            ("views", app.blocks.has_view(&b)),
            ("conn_views", app.blocks.has_conn(ConnHost::Block(b))),
            ("conn_secrets", app.blocks.has_secrets(ConnHost::Block(b))),
            ("focus_ranks", app.blocks.focus_rank(&b).is_some()),
            ("net_start", app.blocks.has_net_start(&b)),
            ("durable_asks", app.blocks.has_durable_ask(b)),
            ("durable_picks", app.blocks.has_pick(b)),
            ("saved.defer", app.saved.defer.contains(&b)),
            ("saved.held_history", app.saved.held_history.contains_key(&b)),
            ("saved.held_restored", app.saved.held_restored.contains(&b)),
            ("foreign.quiet", app.foreign.quiet.contains(&b)),
            ("run_as_ui.auto_ask", app.run_as_ui.auto_ask.contains(&b)),
            (
                "run_as_ui.pending_recent",
                app.run_as_ui.pending_recent.contains_key(&b),
            ),
            ("reported_focus", app.reported_focus == Some(b)),
            ("rdp.blocks", app.rdp.blocks.contains_key(&b)),
            (
                "window search",
                app.wins()
                    .any(|w| w.search.as_ref().is_some_and(|s| s.block == b)),
            ),
            (
                "window capture",
                app.wins().any(|w| {
                    matches!(w.capture, Some(Capture::Select { block, .. } | Capture::Report { block, .. }) if block == b)
                }),
            ),
            ("dialogs", app.dialogs.iter().any(|d| d.block == b)),
        ];
        checks
            .into_iter()
            .filter(|(_, present)| *present)
            .map(|(name, _)| name)
            .collect()
    }

    /// A first terminal block in the empty tab of window `wid` (in memory), then a second one to its right.
    fn two_blocks(&mut self, wid: WindowId) -> (BlockId, BlockId) {
        self.action(wid, Action::NewBlock);
        self.action(wid, Action::Split(Direction::Right));
        let blocks = self.active_blocks(wid);
        assert_eq!(blocks.len(), 2, "two blocks in the tab");
        (blocks[0], blocks[1])
    }

    /// Makes block `b` an SSH terminal on `host` (no connection is made: only the block's slot says so).
    fn make_ssh(&mut self, b: BlockId, host: &str) -> ConnectionKey {
        let slot = SshSlot::new(HostParams::new(host), PromptPolicy::NoPrompts);
        let key = slot.key();
        let view = self.app.blocks.term_mut(&b).expect("terminal block");
        view.ssh = Some(SshView {
            slot,
            name: host.into(),
            cwd: None,
            durable: None,
            run_as: None,
        });
        key
    }

    /// A dialog of `kind` over block `b` for connection `key`; its id.
    fn add_dialog(&mut self, b: BlockId, key: &ConnectionKey, kind: DialogKind) -> u64 {
        let id = self.app.next_dialog;
        self.app.next_dialog += 1;
        self.app.dialogs.push(Dialog {
            id,
            block: b,
            connection: key.clone(),
            kind,
            form: Form::run_as_user(Text::data("t"), Text::data("x"), &[]),
        });
        id
    }

    fn dialog_block(&self, id: u64) -> Option<BlockId> {
        self.dialogs.iter().find(|d| d.id == id).map(|d| d.block)
    }
}

// ----- building ----------------------------------------------------------------------------------

#[test]
fn the_app_builds_without_window_gpu_or_processes() {
    let app = test_app();
    // As at the first start: one window with one empty tab, no shell started.
    assert_eq!(app.session.windows.len(), 1);
    let wid = app.first_window();
    assert_eq!(app.session.window(wid).map(|w| w.tabs.len()), Some(1));
    assert!(app.active_blocks(wid).is_empty());
    assert!(app.blocks.no_terms());
    assert_eq!(app.started(), 0);
    // The window's state waits for its first frame; no frame runs.
    assert!(!app.win_active);
    assert_eq!(app.wins().map(|w| w.id).collect::<Vec<_>>(), [wid]);
    assert!(app.clipboard.is_none());
    assert!(!app.rdp.software);
    assert!(app.ipc.is_none());
}

#[test]
fn entering_and_leaving_a_frame_keeps_the_window() {
    let mut app = test_app();
    let wid = app.first_window();
    let seen = app.in_frame(wid, |a| (a.win_active, a.win.id, a.other_wins().count()));
    assert_eq!(seen, (true, wid, 0));
    assert!(!app.win_active);
    assert_eq!(app.wins().map(|w| w.id).collect::<Vec<_>>(), [wid]);
}

// ----- actions -----------------------------------------------------------------------------------

#[test]
fn new_tab_adds_an_empty_tab_and_activates_it() {
    let mut app = test_app();
    let wid = app.first_window();
    let first = app
        .session
        .window(wid)
        .and_then(|w| w.active())
        .map(|t| t.id);
    app.action(wid, Action::NewTab);
    let w = app.session.window(wid).expect("window");
    assert_eq!(w.tabs.len(), 2);
    let active = w.active().expect("active tab");
    assert_ne!(Some(active.id), first);
    assert_eq!(active.blocks().len(), 0);
    // An empty tab starts nothing.
    assert_eq!(app.started(), 0);
    assert!(app.win_state(wid).is_some_and(|w| w.scroll_to_active));
}

#[test]
fn new_block_and_split_start_terminals_in_memory() {
    let mut app = test_app();
    let wid = app.first_window();
    app.action(wid, Action::NewBlock);
    let first = app.active_blocks(wid);
    assert_eq!(first.len(), 1);
    assert_eq!(app.started(), 1);
    assert!(app.blocks.term(&first[0]).is_some_and(|b| b.term.is_some()));

    app.action(wid, Action::Split(Direction::Right));
    let blocks = app.active_blocks(wid);
    assert_eq!(blocks.len(), 2);
    assert_eq!(app.started(), 2);
    let new = blocks
        .iter()
        .copied()
        .find(|b| *b != first[0])
        .expect("new block");
    assert!(app.blocks.term(&new).is_some_and(|b| b.term.is_some()));
    // The new block is the focused one, to the right of the first.
    assert_eq!(app.active_focus(wid), Some(new));
}

#[test]
fn focus_actions_move_the_focus_between_blocks() {
    let mut app = test_app();
    let wid = app.first_window();
    let (left, right) = app.two_blocks(wid);
    assert_eq!(app.active_focus(wid), Some(right));
    app.action(wid, Action::Focus(Direction::Left));
    assert_eq!(app.active_focus(wid), Some(left));
    app.action(wid, Action::Focus(Direction::Right));
    assert_eq!(app.active_focus(wid), Some(right));
    app.action(wid, Action::FocusNumber(1));
    assert_eq!(app.active_focus(wid), Some(left));
}

#[test]
fn close_block_action_asks_while_the_shell_may_be_busy() {
    let mut app = test_app();
    let wid = app.first_window();
    let (left, right) = app.two_blocks(wid);
    app.action(wid, Action::CloseBlock);
    // No process to look at: the shell counts as busy, the default setting asks first.
    let confirm = app.win_state(wid).and_then(|w| w.confirm.as_ref());
    assert!(confirm.is_some_and(|c| c.plan.target == CloseTarget::Block(right)));
    assert_eq!(app.active_blocks(wid), [left, right]);
    assert!(app.blocks.has_term(&right));
}

#[test]
fn close_block_action_closes_the_focused_block() {
    let mut app = test_app();
    app.no_close_questions();
    let wid = app.first_window();
    let (left, right) = app.two_blocks(wid);
    app.action(wid, Action::CloseBlock);
    assert!(app.win_state(wid).is_some_and(|w| w.confirm.is_none()));
    assert_eq!(app.active_blocks(wid), [left]);
    assert!(app.mentions(right).is_empty(), "{:?}", app.mentions(right));
    // The closed block's program ended.
    let starts = crate::sync::lock(&app.starts);
    assert!(starts[1].1.killed());
}

// ----- closing forgets everything ----------------------------------------------------------------

#[test]
fn closing_a_block_forgets_it_everywhere() {
    let mut app = test_app();
    let wid = app.first_window();
    let (left, right) = app.two_blocks(wid);
    app.mark_everywhere(right);
    app.close_block_now(right);
    assert!(app.mentions(right).is_empty(), "{:?}", app.mentions(right));
    // The other block keeps its terminal.
    assert!(app.blocks.has_term(&left));
}

#[test]
fn closing_a_tab_forgets_its_blocks() {
    let mut app = test_app();
    app.no_close_questions();
    let wid = app.first_window();
    let (a, b) = app.two_blocks(wid);
    app.action(wid, Action::NewTab);
    app.action(wid, Action::NewBlock);
    let other = app.active_blocks(wid)[0];
    let tab = app.session.locate_block(a).map(|(_, t)| t).expect("tab");
    app.mark_everywhere(a);
    app.mark_everywhere(b);
    app.in_frame(wid, |app| app.request_close(CloseTarget::Tab(tab)));
    assert!(app.session.tab(tab).is_none());
    assert!(app.mentions(a).is_empty(), "{:?}", app.mentions(a));
    assert!(app.mentions(b).is_empty(), "{:?}", app.mentions(b));
    assert!(app.blocks.has_term(&other));
}

#[test]
fn closing_a_window_forgets_its_blocks_and_its_state() {
    let mut app = test_app();
    app.no_close_questions();
    let first = app.first_window();
    app.action(first, Action::NewWindow);
    let second = *app
        .window_ids()
        .iter()
        .find(|w| **w != first)
        .expect("new window");
    let (a, b) = app.two_blocks(second);
    app.action(first, Action::NewBlock);
    let kept = app.active_blocks(first)[0];
    app.mark_everywhere(a);
    app.mark_everywhere(b);
    app.in_frame(second, |app| app.request_close(CloseTarget::Window(second)));
    assert!(!app.quitting, "another window is left");
    assert!(app.session.window(second).is_none());
    assert!(app.win_state(second).is_none());
    assert_eq!(app.wins().map(|w| w.id).collect::<Vec<_>>(), [first]);
    assert!(app.mentions(a).is_empty(), "{:?}", app.mentions(a));
    assert!(app.mentions(b).is_empty(), "{:?}", app.mentions(b));
    assert!(app.blocks.has_term(&kept));
}

#[test]
fn closing_the_last_window_quits_and_keeps_the_blocks() {
    let mut app = test_app();
    app.no_close_questions();
    let wid = app.first_window();
    let (a, _) = app.two_blocks(wid);
    app.in_frame(wid, |app| app.request_close(CloseTarget::Window(wid)));
    // The program ends; the blocks stay for the saved state.
    assert!(app.quitting);
    assert!(app.session.window(wid).is_some());
    assert!(app.blocks.has_term(&a));
}

#[test]
fn closing_view_blocks_forgets_their_views() {
    let mut app = test_app();
    let wid = app.first_window();
    let (term, _) = app.two_blocks(wid);
    let folder = app.dir.join("folder");
    std::fs::create_dir(&folder).expect("folder");
    let mut opened = Vec::new();
    for spec in [
        BlockSpec::directory(folder.to_string_lossy()),
        BlockSpec::connections(),
    ] {
        let id = app
            .session
            .split_block(term, Direction::Down, spec)
            .expect("split");
        app.spawn_block(id, TermSize::default());
        opened.push(id);
    }
    let (dir_block, conn_block) = (opened[0], opened[1]);
    // No terminal: a directory view and a connections view.
    assert!(app.blocks.has_view(&dir_block));
    assert!(app.blocks.has_conn(ConnHost::Block(conn_block)));
    assert!(!app.blocks.has_term(&dir_block));
    assert!(!app.blocks.has_term(&conn_block));
    for b in opened {
        app.mark_everywhere(b);
        app.close_block_now(b);
        assert!(app.mentions(b).is_empty(), "{:?}", app.mentions(b));
    }
}

// ----- dialogs follow their connection -----------------------------------------------------------

#[test]
fn a_question_moves_to_another_block_of_its_connection() {
    let mut app = test_app();
    let wid = app.first_window();
    let (a, b) = app.two_blocks(wid);
    let key = app.make_ssh(a, "h1");
    assert_eq!(app.make_ssh(b, "h1"), key);
    let d = app.add_dialog(a, &key, DialogKind::Prompt(None));
    app.close_block_now(a);
    assert_eq!(app.dialog_block(d), Some(b));
    // The last block of the connection goes: the question is cancelled.
    app.close_block_now(b);
    assert_eq!(app.dialog_block(d), None);
    assert!(app.dialogs.is_empty());
}

#[test]
fn a_question_stays_while_its_block_uses_the_connection() {
    let mut app = test_app();
    let wid = app.first_window();
    let (a, b) = app.two_blocks(wid);
    let key = app.make_ssh(a, "h1");
    let d = app.add_dialog(a, &key, DialogKind::Prompt(None));
    app.close_block_now(b);
    assert_eq!(app.dialog_block(d), Some(a));
}

#[test]
fn a_question_of_another_connection_is_not_moved_to_a_foreign_block() {
    let mut app = test_app();
    let wid = app.first_window();
    let (a, b) = app.two_blocks(wid);
    let key = app.make_ssh(a, "h1");
    app.make_ssh(b, "h2");
    let d = app.add_dialog(a, &key, DialogKind::Prompt(None));
    app.close_block_now(a);
    assert_eq!(app.dialog_block(d), None);
}

#[test]
fn a_run_as_dialog_goes_with_its_block() {
    let mut app = test_app();
    let wid = app.first_window();
    let (a, b) = app.two_blocks(wid);
    let key = app.make_ssh(a, "h1");
    app.make_ssh(b, "h1");
    let d = app.add_dialog(a, &key, DialogKind::RunAsUser(Vec::new()));
    app.close_block_now(a);
    // Never moved to the other block of the same connection.
    assert_eq!(app.dialog_block(d), None);
}

#[test]
fn an_rdp_dialog_without_its_rdp_block_is_dropped() {
    let mut app = test_app();
    let wid = app.first_window();
    let (a, _) = app.two_blocks(wid);
    let key = app.make_ssh(a, "h1");
    let d = app.add_dialog(a, &key, DialogKind::RdpLogin);
    // Block `a` is no RDP block: the dialog has no session to belong to.
    app.reanchor_dialogs();
    assert_eq!(app.dialog_block(d), None);
}

// ----- per-block state (AA-01) -------------------------------------------------------------------

impl TestApp {
    /// A directory block and a connections block below block `below` (their views, no terminals).
    fn view_blocks(&mut self, below: BlockId) -> (BlockId, BlockId) {
        let folder = self.dir.join("folder");
        std::fs::create_dir_all(&folder).expect("folder");
        let mut opened = Vec::new();
        for spec in [
            BlockSpec::directory(folder.to_string_lossy()),
            BlockSpec::connections(),
        ] {
            let id = self
                .session
                .split_block(below, Direction::Down, spec)
                .expect("split");
            self.spawn_block(id, TermSize::default());
            opened.push(id);
        }
        (opened[0], opened[1])
    }
}

#[test]
fn with_view_takes_the_views_out_while_it_runs_and_puts_them_back() {
    let mut app = test_app();
    let wid = app.first_window();
    let (term, _) = app.two_blocks(wid);
    let (dir_block, _) = app.view_blocks(term);
    let seen = app.with_view(dir_block, |_, host| {
        host.app_for_tests().blocks.has_view(&dir_block)
    });
    assert_eq!(seen, Some(false), "taken out while the call runs");
    assert!(app.blocks.has_view(&dir_block), "put back afterwards");
    // A block without views: nothing runs.
    assert_eq!(app.with_view(term, |_, _| ()), None);
}

#[test]
fn with_view_closes_the_views_of_a_block_closed_while_it_runs() {
    let mut app = test_app();
    let wid = app.first_window();
    let (term, _) = app.two_blocks(wid);
    let (dir_block, _) = app.view_blocks(term);
    app.with_view(dir_block, |_, host| {
        host.app_for_tests().close_block_now(dir_block)
    });
    assert!(!app.blocks.has_view(&dir_block));
    assert!(
        app.mentions(dir_block).is_empty(),
        "{:?}",
        app.mentions(dir_block)
    );
}

#[test]
fn the_status_popup_and_the_settings_keep_connections_state_apart_from_the_blocks() {
    let mut app = test_app();
    let wid = app.first_window();
    let (term, _) = app.two_blocks(wid);
    let (_, conn_block) = app.view_blocks(term);
    app.in_frame(wid, |a| a.open_status_popup());
    let popup = app.blocks.conn(ConnHost::Popup);
    assert!(popup.is_some_and(|v| v.section == crate::connview::Section::Open));
    // The block's own view is untouched (a block starts on "Verwalten").
    assert!(
        app.blocks
            .conn(ConnHost::Block(conn_block))
            .is_some_and(|v| v.section == crate::connview::Section::Manage)
    );
    // Closing the block leaves the popup; closing the popup leaves the other blocks.
    app.close_block_now(conn_block);
    assert!(app.blocks.has_conn(ConnHost::Popup));
    let (_, conn2) = app.view_blocks(term);
    app.in_frame(wid, |a| a.close_status_popup());
    assert!(!app.blocks.has_conn(ConnHost::Popup));
    assert!(!app.blocks.has_secrets(ConnHost::Popup));
    assert!(app.blocks.has_conn(ConnHost::Block(conn2)));
}

#[test]
fn the_focus_order_keeps_the_other_blocks_when_one_closes() {
    let mut app = test_app();
    let wid = app.first_window();
    let (left, right) = app.two_blocks(wid);
    app.in_frame(wid, |a| {
        a.show_block(right);
        a.show_block(left);
    });
    let rank = |a: &TestApp, b: BlockId| a.blocks.focus_rank(&b);
    let (l, r) = (rank(&app, left), rank(&app, right));
    assert!(l > r && r.is_some(), "left focused last: {l:?} > {r:?}");
    app.close_block_now(right);
    assert_eq!(rank(&app, right), None);
    assert_eq!(rank(&app, left), l);
}

#[test]
fn the_answer_to_the_network_folder_question_is_used_by_the_next_start_only() {
    let mut app = test_app();
    let wid = app.first_window();
    let (left, _) = app.two_blocks(wid);
    app.blocks.set_net_start(left, block::StartChoice::Home);
    app.spawn_block(left, TermSize::default());
    assert!(!app.blocks.has_net_start(&left));
    assert!(app.blocks.term(&left).is_some_and(|b| b.term.is_some()));
}

/// Whether block `b` shows the network question (and so has made no view that touches a path).
#[cfg(windows)]
fn asks(app: &mut TestApp, b: BlockId) -> bool {
    app.with_view(b, |st, _| st.root().is_net_question())
        .unwrap_or(false)
}

/// Every view block restored with a network path of this machine shows the question first and
/// touches nothing (directory, log, file, file tabs, a file over a directory); a local one is
/// made as before. The state of an asking block stays as it was.
#[cfg(windows)]
#[test]
fn restored_view_blocks_with_a_network_path_ask_first() {
    use tangram_layout::{OpenFile, Source};
    let net = r"\\fake-test-server.invalid\share";
    let mut over = BlockSpec::file(OpenFile::new(format!(r"{net}\a.txt")));
    if let BlockSpec::File { below, .. } = &mut over {
        *below = Some(Box::new(BlockSpec::directory(net)));
    }
    let tabs = BlockSpec::file_block(
        vec![
            OpenFile::new(r"C:\local.txt"),
            OpenFile::new(format!(r"{net}\b.txt")),
        ],
        0,
        Source::Local,
    )
    .expect("tabs");
    let net_specs = [
        BlockSpec::directory(net),
        BlockSpec::log(format!(r"{net}\app.log")),
        BlockSpec::file(OpenFile::new(format!(r"{net}\a.txt"))),
        over,
        tabs,
    ];
    let mut saved = Session::new();
    let first = saved.new_window(None, net_specs[0].clone()).block;
    let mut net_blocks = vec![(first, net_specs[0].clone())];
    for spec in net_specs.iter().skip(1) {
        let b = saved
            .split_block(first, Direction::Right, spec.clone())
            .expect("split");
        net_blocks.push((b, spec.clone()));
    }
    let local_dir = TestDir::new("local-dir");
    let local_path = local_dir.path().to_string_lossy().into_owned();
    let local = saved
        .split_block(
            first,
            Direction::Down,
            BlockSpec::directory(local_path.clone()),
        )
        .expect("split");
    let mut app = test_app_with(Some(&saved));
    for (b, spec) in &net_blocks {
        // As read from the saved state (fields the file leaves out have their defaults).
        let restored = app.session.spec(*b).cloned();
        assert!(restored.is_some(), "{spec:?} restored");
        assert!(app.create_view(*b));
        assert!(asks(&mut app, *b), "{spec:?} asks first");
        let kept = app.with_view(*b, |st, _| st.spec()).flatten();
        assert_eq!(kept, restored, "the state stays as it was");
    }
    assert!(app.create_view(local));
    assert!(!asks(&mut app, local));
    // The views made again (reconnect, release of held blocks) ask as well.
    app.drop_view(first);
    assert!(app.create_view(first));
    assert!(asks(&mut app, first));
    // Restored blocks leave no mark for a directory a typed command opens later.
    assert!(!app.take_net_question(net));
}

/// "Öffnen" makes the views as usual (one question per network path of the block); "Abbrechen"
/// closes the block.
#[cfg(windows)]
#[test]
fn the_answer_to_a_restored_question_opens_or_closes() {
    use eframe::egui::{Key, Modifiers};
    use tangram_layout::OpenFile;
    let net = r"\\fake-test-server.invalid\share";
    let mut over = BlockSpec::log(format!(r"{net}\app.log"));
    if let BlockSpec::Log { below, .. } = &mut over {
        *below = Some(Box::new(BlockSpec::directory(net)));
    }
    let mut saved = Session::new();
    let opens = saved.new_window(None, over.clone()).block;
    let file = BlockSpec::file(OpenFile::new(format!(r"{net}\a.txt")));
    let closes = saved
        .split_block(opens, Direction::Right, file)
        .expect("split");
    let mut app = test_app_with(Some(&saved));
    let wid = app.first_window();
    for b in [opens, closes] {
        assert!(app.create_view(b));
    }
    let key = |app: &mut TestApp, b, key| {
        app.in_frame(wid, |a| {
            a.view_key(
                b,
                key,
                None,
                Modifiers::NONE,
                area(),
                &metrics(),
                1.0,
                Instant::now(),
            );
            a.run_view_actions(area(), &metrics(), 1.0);
        });
    };
    // Tab to "Öffnen", Enter: the next path of the block (the directory below the log) asks.
    key(&mut app, opens, Key::Tab);
    key(&mut app, opens, Key::Enter);
    assert!(asks(&mut app, opens), "the second path asks too");
    key(&mut app, opens, Key::Tab);
    key(&mut app, opens, Key::Enter);
    assert!(!asks(&mut app, opens), "both answered: the views are made");
    let depth = app.with_view(opens, |st, _| st.depth()).unwrap_or(0);
    assert_eq!(depth, 2, "the log over the directory");
    assert_eq!(app.blocks.net_ask(&opens), None);
    // Enter on the default "Abbrechen": the block closes.
    key(&mut app, closes, Key::Enter);
    assert!(app.session.spec(closes).is_none());
}

/// "Abbrechen" in a restored file block with tabs on this machine drops only the tabs of the path
/// asked: the block stays with the others (the next network path asks as before), the saved
/// state has the tabs no more. A block with network tabs only closes.
#[cfg(windows)]
#[test]
fn cancel_in_a_file_block_with_local_tabs_drops_only_the_network_tabs() {
    use eframe::egui::{Key, Modifiers};
    use tangram_layout::{OpenFile, Source};
    let net = r"\\fake-test-server.invalid\share";
    let (net_a, net_b) = (format!(r"{net}\a.txt"), format!(r"{net}\b.txt"));
    let dir = TestDir::new("netask-tabs");
    let local = |n: &str| {
        let p = dir.path().join(n);
        std::fs::write(&p, "text").expect("test file");
        p.to_string_lossy().into_owned()
    };
    let (one, two) = (local("one.txt"), local("two.txt"));
    let files = |paths: &[&String]| paths.iter().map(|p| OpenFile::new(p.as_str())).collect();
    let mixed = BlockSpec::file_block(files(&[&one, &net_a, &two, &net_b]), 1, Source::Local)
        .expect("tabs");
    let only_net = BlockSpec::file_block(files(&[&net_a, &net_b]), 0, Source::Local).expect("tabs");
    let mut saved = Session::new();
    let m = saved.new_window(None, mixed).block;
    let n = saved
        .split_block(m, Direction::Right, only_net)
        .expect("split");
    let mut app = test_app_with(Some(&saved));
    let wid = app.first_window();
    for b in [m, n] {
        assert!(app.create_view(b));
        assert!(asks(&mut app, b));
    }
    let cancel = |app: &mut TestApp, b| {
        app.in_frame(wid, |a| {
            a.view_key(
                b,
                Key::Enter,
                None,
                Modifiers::NONE,
                area(),
                &metrics(),
                1.0,
                Instant::now(),
            );
            a.run_view_actions(area(), &metrics(), 1.0);
        });
    };
    let tabs = |app: &TestApp, b| {
        let (files, active) = app.session.spec(b).and_then(BlockSpec::file_tabs)?;
        let paths: Vec<String> = files.into_iter().map(|f| f.path).collect();
        Some((paths, active))
    };
    // "Abbrechen" for a.txt (the active tab): the block asks for b.txt, a.txt is gone from the
    // saved state, the next tab is active.
    cancel(&mut app, m);
    assert!(asks(&mut app, m), "the next network path asks");
    assert_eq!(
        tabs(&app, m),
        Some((vec![one.clone(), two.clone(), net_b.clone()], 1))
    );
    // A restart now asks for b.txt only and shows no a.txt.
    let mut again = test_app_with(Some(&app.session.clone()));
    assert!(again.create_view(m));
    assert!(asks(&mut again, m));
    assert_eq!(tabs(&again, m), tabs(&app, m));
    // "Abbrechen" for b.txt: the local tabs open, the active one stays.
    cancel(&mut app, m);
    assert!(!asks(&mut app, m), "all answered: the views are made");
    assert_eq!(app.blocks.net_ask(&m), None);
    assert_eq!(tabs(&app, m), Some((vec![one.clone(), two.clone()], 1)));
    let shown = app
        .with_view(m, |st, _| st.file_tabs_mut().map(|t| t.len()))
        .flatten();
    assert_eq!(shown, Some(2), "a file block with the two local tabs");
    // Network tabs only: "Abbrechen" closes the block.
    cancel(&mut app, n);
    assert!(app.session.spec(n).is_none());
    assert!(app.session.spec(m).is_some());
}

/// A question not answered before the program ends keeps the network path in the saved state;
/// the next start asks again, also after two starts.
#[cfg(windows)]
#[test]
fn an_unanswered_question_survives_two_starts() {
    let net = r"\\fake-test-server.invalid\share";
    let mut saved = Session::new();
    let b = saved.new_window(None, BlockSpec::directory(net)).block;
    for start in 0..3 {
        let mut app = test_app_with(Some(&saved));
        assert!(app.create_view(b));
        assert!(asks(&mut app, b), "start {start} asks");
        // The state the program writes at the end.
        let spec = app.with_view(b, |st, _| st.spec()).flatten();
        assert_eq!(spec, Some(BlockSpec::directory(net)));
        saved = app.session.clone();
        assert_eq!(saved.spec(b), Some(&BlockSpec::directory(net)));
    }
}

/// A directory the shell reported asks (its own text); not answered before the end, the next
/// start asks again with the text for the saved state instead of opening the home folder.
#[cfg(windows)]
#[test]
fn a_shell_folder_question_is_kept_for_the_next_start() {
    use crate::view::netask::NetAskFrom;
    let net = r"\\fake-test-server.invalid\share";
    let mut app = test_app();
    let wid = app.first_window();
    app.in_frame(wid, |a| {
        a.open_directory_from(
            net.to_string(),
            crate::ipc::Origin::ShellCwd,
            area(),
            &metrics(),
            1.0,
        );
    });
    let b = app
        .session
        .windows
        .iter()
        .flat_map(|w| w.tabs.iter())
        .flat_map(|t| t.blocks())
        .find(|id| app.session.spec(*id) == Some(&BlockSpec::directory(net)))
        .expect("the directory block");
    app.create_view(b);
    assert!(asks(&mut app, b));
    assert_eq!(app.blocks.net_ask(&b), Some(NetAskFrom::Shell));
    let saved = app.session.clone();
    let mut again = test_app_with(Some(&saved));
    assert!(again.create_view(b));
    assert!(asks(&mut again, b));
    assert_eq!(again.blocks.net_ask(&b), Some(NetAskFrom::Saved));
}
