//! The app side of the block views: creating them for a block, drawing, keyboard, the block
//! menu, running their actions and keeping the session up to date.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Rect};
use tangram_fs::FsWorker;
use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, Connection, DEFAULT_ZOOM_PERCENT, Source};

use super::conn::ConnContent;
use super::dir::DirView;
use super::log::LogView;
use super::source::SourceHandle;
use super::{BlockContent, HeaderInfo, KeyPress, ViewAction, ViewStack};
use crate::app::{NoticeSource, TangramApp};
use crate::blockstate::ConnHost;
use crate::menu::{BlockOp, DisabledReason, Menu, MenuCmd, MenuRow};
use crate::render::Metrics;
use crate::tiles::BlockGeom;

impl TangramApp {
    /// The worker threads for file access on this machine (sidebar, home folder of new
    /// blocks). Views use the handle of their own source ([`TangramApp::source`]).
    pub(crate) fn fs_worker(&self) -> &FsWorker {
        self.sources.local().fs()
    }

    /// The handle of `source`, shared by all views of it (`None`: this version cannot
    /// provide it; the block then says so).
    pub(crate) fn source(&mut self, source: &Source) -> Option<Arc<SourceHandle>> {
        let ssh_dir = self.ssh_dir();
        // A block of a loaded workspace or tab connects only after "Verbinden".
        let connect = !self.saved.no_connect;
        let (sources, remote, config, waker) = (
            &mut self.sources,
            &mut self.remote,
            &self.config,
            &self.waker,
        );
        sources.get(source, |s| {
            super::remote_app::provider(s, remote, config, ssh_dir.as_ref(), waker, connect)
        })
    }

    /// The source of a view block opened from block `from` (widgets "Verzeichnis", "System",
    /// "Prozesse", the app menu, the block menu). An SSH terminal block hands on its connection:
    /// the new block shows that machine. Everything else
    /// (local and WSL terminals, local view blocks, no block) opens this machine; a remote view
    /// block hands on its connection like an SSH block. Both hand on the user they run
    /// as.
    pub(crate) fn source_for_new_block(&self, from: Option<BlockId>) -> Source {
        source_from(from.and_then(|id| self.session.spec(id)))
    }

    /// The working directory an SSH block `from` reported (OSC 7), if it is an absolute path
    /// there (POSIX: the helper runs on Linux only).
    fn remote_cwd(&self, from: Option<BlockId>) -> Option<String> {
        let ssh = self.blocks.term(&from?)?.ssh.as_ref()?;
        let cwd = ssh.cwd.as_deref()?;
        tangram_fs::PathStyle::Posix
            .normalize(cwd, None, None)
            .ok()
            .filter(|p| tangram_fs::PathStyle::Posix.is_absolute(p))
    }

    /// "System" (widget, app menu, block menu): of the SSH machine if `from` is an SSH block.
    pub(crate) fn open_system_block(
        &mut self,
        from: Option<BlockId>,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let spec = BlockSpec::system().with_source(self.source_for_new_block(from));
        self.add_view_block(spec, area, m, ppp);
    }

    /// "Prozesse" (widget, app menu, block menu): of the SSH machine if `from` is an SSH block.
    pub(crate) fn open_processes_block(
        &mut self,
        from: Option<BlockId>,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let spec = BlockSpec::processes().with_source(self.source_for_new_block(from));
        self.add_view_block(spec, area, m, ppp);
    }

    /// Whether block `id` shows a view instead of a terminal.
    pub(crate) fn is_view_block(&self, id: BlockId) -> bool {
        self.blocks.has_view(&id)
    }

    /// Creates the views of block `id` from its spec. Returns `false` for terminals.
    pub(crate) fn create_view(&mut self, id: BlockId) -> bool {
        let Some(spec) = self.session.spec(id).cloned() else {
            return false;
        };
        if self.blocks.has_view(&id) {
            return true;
        }
        if matches!(spec, BlockSpec::Terminal { .. } | BlockSpec::Unknown) {
            return false;
        }
        let mut host = Host {
            app: self,
            block: id,
            actions: Vec::new(),
        };
        // A source this version cannot provide: the block says so and keeps its spec; nothing
        // touches the paths on this machine.
        let stack = make_stack(&mut host, &spec).unwrap_or_else(|| {
            ViewStack::new(Box::new(super::unavailable::Unavailable::new(spec.clone())))
        });
        let actions = std::mem::take(&mut host.actions);
        self.blocks.set_view(id, stack);
        self.pending_views
            .extend(actions.into_iter().map(|a| (id, a)));
        true
    }

    /// Runs `f` with the views of block `id` taken out of the table (so that `f` may use the
    /// whole app). Afterwards the state of the bottom view goes into the session.
    pub(crate) fn with_view<R>(
        &mut self,
        id: BlockId,
        f: impl FnOnce(&mut ViewStack, &mut Host) -> R,
    ) -> Option<R> {
        let mut stack = self.blocks.take_view(&id)?;
        let mut host = Host {
            app: self,
            block: id,
            actions: Vec::new(),
        };
        let r = f(&mut stack, &mut host);
        let actions = std::mem::take(&mut host.actions);
        if let Some(spec) = stack.spec()
            && let Some(s) = self.session.spec_mut(id)
            && *s != spec
        {
            *s = spec;
        }
        if self.session.spec(id).is_some() {
            self.blocks.set_view(id, stack);
            self.pending_views
                .extend(actions.into_iter().map(|a| (id, a)));
        } else {
            self.close_views(id, stack);
        }
        Some(r)
    }

    /// The block is gone: its views clean up.
    pub(crate) fn drop_view(&mut self, id: BlockId) {
        if let Some(stack) = self.blocks.take_view(&id) {
            self.close_views(id, stack);
        }
        self.pending_views.retain(|(b, _)| *b != id);
    }

    fn close_views(&mut self, id: BlockId, stack: ViewStack) {
        let mut host = Host {
            app: self,
            block: id,
            actions: Vec::new(),
        };
        for mut v in stack.into_views() {
            v.close(&mut host);
        }
    }

    /// Draws the body of view block `g`.
    pub(crate) fn view_body(
        &mut self,
        ui: &egui::Ui,
        g: &BlockGeom,
        focused: bool,
        now: Instant,
    ) -> Option<Duration> {
        let active = focused && self.win.focused;
        let painted = self.with_view(g.id, |st, h| st.top_mut().paint(h, ui, g, active, now))?;
        // The "back" side button of the mouse over a file view: like the back button in the title.
        if self
            .blocks
            .view(&g.id)
            .is_some_and(|st| st.top().mouse_back())
            && side_back_pressed(ui, g)
        {
            self.view_back(g.id);
        }
        // A remote block that lost its helper: a strip with the state over the views.
        let strip = self
            .blocks
            .view(&g.id)
            .filter(|st| !st.waiting())
            .and_then(|st| st.remote())
            .map(|src| super::remote_ui::paint_strip(ui, g.body, g.id, src));
        let strip_wait = strip.and_then(|s| s.wait);
        if let Some(a) = strip.and_then(|s| s.act) {
            self.pending_views.push((g.id, ViewAction::RunAs(a)));
        }
        if !self.pending_views.is_empty() {
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        let wait = match (painted.wait, strip_wait) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        // No repaints while the window is minimised.
        wait.filter(|_| !self.win.minimized)
    }

    /// Each frame: drives the helpers of the remote sources in use and makes the views
    /// of a remote block again once its helper is (again) ready. Views with unsaved changes
    /// stay as they are (saving goes to the new connection).
    pub(crate) fn poll_remote_views(&mut self) {
        self.sources.poll();
        self.poll_run_as_ui();
        let again: Vec<BlockId> = self
            .blocks
            .views()
            .filter(|(_, st)| st.reconnected())
            .map(|(id, _)| *id)
            .collect();
        for id in again {
            // Unsaved changes and output streams (whose lines exist only in the view) stay as
            // they are.
            let unsaved = self.blocks.view(&id).is_some_and(|st| {
                st.views().any(|v| {
                    v.unsaved().is_some() || v.file_tabs().is_some_and(|ft| ft.has_streams())
                })
            });
            if unsaved {
                if let Some(st) = self.blocks.view_mut(&id) {
                    st.keep_after_reconnect();
                }
                continue;
            }
            self.drop_view(id);
            self.create_view(id);
        }
    }

    /// A key for the view block with the keyboard focus. Keys the view does not use run the
    /// shortcuts (with Ctrl or Alt).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn view_key(
        &mut self,
        id: BlockId,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) {
        let k = KeyPress {
            key,
            physical,
            mods,
            area,
            m: *m,
            ppp,
            now,
        };
        let used = self
            .with_view(id, |st, h| st.top_mut().key(h, &k))
            .unwrap_or(false);
        if used {
            self.win.suppress_text = true;
            (self.waker)();
        } else if crate::rdpkeys::capturing(id) {
            // An RDP block whose keys come from the window messages: only its local shortcuts get here.
            self.rdp_shortcut(id, key, physical, mods, area, m, ppp, now);
        } else if crate::keys::view_passes_to_shortcuts(key, mods) {
            self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
        }
    }

    /// Typed text for the view block with the keyboard focus.
    pub(crate) fn view_text(&mut self, id: BlockId, text: &str) {
        self.with_view(id, |st, h| st.top_mut().text(h, text));
    }

    /// "Back" in the block title: inside the top view, otherwise to the view below.
    pub(crate) fn view_back(&mut self, id: BlockId) {
        self.with_view(id, |st, h| {
            if !st.can_back() {
                return;
            }
            if st.top().can_back() {
                st.top_mut().back(h);
            } else if st.depth() > 1 {
                h.act(ViewAction::Close);
            }
        });
    }

    /// Header data of a view block: title, tooltip, status chip, whether "back" does something,
    /// and where it works (kind and connection name, as the location chip shows it).
    pub(crate) fn view_header(&self, id: BlockId) -> Option<HeaderInfo> {
        let st = self.blocks.view(&id)?;
        let top = st.top();
        let (mut title, mut tip) = (top.title(), top.tooltip());
        // A remote block names its machine: `web: notes.md`, tooltip `web:/home/u/…`.
        if let Some(h) = st.remote().and_then(|s| s.host()) {
            title = format!("{h}: {title}");
            tip = if tip.starts_with('/') {
                format!("{h}:{tip}")
            } else {
                format!("{h}\n{tip}")
            };
        }
        // Where the block works: the same chip as a terminal block shows. Views of no place
        // (RDP, connections, unavailable) have none.
        let location = st.location();
        Some(super::HeaderInfo {
            title,
            tooltip: tip,
            chip: top.chip(),
            can_back: st.can_back(),
            location,
            kind_label: top.kind_label(),
        })
    }

    /// The switch in the block title of a view block.
    pub(crate) fn view_toggle(&self, id: BlockId) -> Option<super::HeaderToggle> {
        self.blocks.view(&id)?.top().header_toggle()
    }

    /// Whether views may take keys now: no window menu, question or dialog over the window.
    pub(crate) fn views_have_keyboard(&self) -> bool {
        self.win.menu.is_none()
            && self.win.confirm.is_none()
            && self.win.rename.is_none()
            && self.win.icon_pick.is_none()
            && self.win.disconnect.is_none()
            && !self.win.about
            && !self.paste_ask_open()
    }

    /// Whether the pointer may reach the blocks: [`Self::views_have_keyboard`], and no connections popup or
    /// other window-wide question open (they take the mouse like the menu; `handle_mouse` is off then too).
    pub(crate) fn views_have_pointer(&self) -> bool {
        self.views_have_keyboard() && !self.win.status_popup && self.win.durable_toggle.is_none()
    }

    /// Own zoom of the view of block `id` (`None`: not a view block or no own zoom).
    pub(crate) fn view_zoom_percent(&self, id: BlockId) -> Option<u16> {
        self.blocks.view(&id)?.top().zoom_percent()
    }

    /// Block zoom for a view block; returns `false` for terminals.
    pub(crate) fn view_set_zoom(&mut self, id: BlockId, f: impl FnOnce(u16) -> u16) -> bool {
        if !self.blocks.has_view(&id) {
            return false;
        }
        let old = self.view_zoom_percent(id).unwrap_or(DEFAULT_ZOOM_PERCENT);
        let new = f(old);
        self.with_view(id, |st, _| st.top_mut().set_zoom(old, new));
        true
    }

    /// Files with unsaved changes in `blocks`: block and file name.
    /// The view blocks among `blocks` whose command still runs (output of `tt view`), with the
    /// programs to name.
    pub(crate) fn running_commands(&self, blocks: &[BlockId]) -> Vec<(BlockId, Vec<String>)> {
        blocks
            .iter()
            .filter_map(|b| {
                let st = self.blocks.view(b)?;
                st.views()
                    .find_map(|v| v.running_command())
                    .map(|p| (*b, p))
            })
            .collect()
    }

    pub(crate) fn unsaved_files(&self, blocks: &[BlockId]) -> Vec<(BlockId, String)> {
        let mut out = Vec::new();
        for b in blocks {
            if let Some(st) = self.blocks.view(b) {
                out.extend(st.views().flat_map(|v| v.unsaved_all()).map(|n| (*b, n)));
            }
        }
        out
    }

    /// "Speichern" in the close question: every view of `blocks` saves.
    pub(crate) fn save_unsaved(&mut self, blocks: &[BlockId]) {
        for b in blocks {
            self.with_view(*b, |st, h| {
                for v in st.views_mut() {
                    v.save_unsaved(h);
                }
            });
        }
    }

    /// State of saving before closing: `None` while saves run, else whether all worked (a
    /// conflict or error leaves the file unsaved). Blocks in hidden tabs are not drawn, so
    /// their saves are picked up here.
    pub(crate) fn saves_done(&mut self, blocks: &[BlockId]) -> Option<bool> {
        for b in blocks {
            self.with_view(*b, |st, h| {
                for v in st.views_mut() {
                    v.poll_saving(h);
                }
            });
        }
        let mut ok = true;
        for b in blocks {
            if let Some(st) = self.blocks.view(b) {
                for v in st.views() {
                    if v.saving() {
                        return None;
                    }
                    if v.unsaved().is_some() {
                        ok = false;
                    }
                }
            }
        }
        Some(ok)
    }

    /// Rows of the block menu (right click on the block title). Local terminals: "Verzeichnis hier
    /// öffnen". SSH and WSL blocks end with "Trennen" / "Neu verbinden" for this block only;
    /// WSL has nothing else (its folder is not local).
    pub(crate) fn block_menu_rows(&self, id: BlockId) -> Vec<MenuRow> {
        let mut rows = self.block_own_menu_rows(id);
        if self.blocks.has_view(&id) || self.blocks.has_term(&id) {
            if !rows.is_empty() {
                rows.push(MenuRow::sep());
            }
            rows.extend(self.block_command_rows(id));
        }
        rows
    }

    /// The fixed group of block commands that ends every block menu (and the right-click menu of the
    /// header): split, magnify, undock, find, clear, close, each with its key, only where the block
    /// type knows the command.
    fn block_command_rows(&self, id: BlockId) -> Vec<MenuRow> {
        let magnified = self.tab().is_some_and(|t| t.magnified == Some(id));
        let terminal = self.blocks.term(&id).is_some_and(|b| b.term.is_some());
        // Alt+W closes only the shown tab of a file block with several tabs: no key then.
        let only_tab = self.has_several_file_tabs(id);
        let new_tab = self.session.can_move_block_to_new_tab(id, self.win.id);
        block_command_rows_for(
            id,
            &self.config.keymap,
            self.in_detached_window(),
            magnified,
            terminal,
            only_tab,
            new_tab,
        )
    }

    /// The rows of the "⋯" button of the header (the folded buttons of block `id`).
    pub(crate) fn more_menu_rows(&self, id: BlockId) -> Vec<MenuRow> {
        folded_rows(self.block_command_rows(id))
    }

    /// The entries of the block menu that belong to the block type (before the common commands).
    fn block_own_menu_rows(&self, id: BlockId) -> Vec<MenuRow> {
        if let Some(st) = self.blocks.view(&id) {
            let mut rows = st.top().menu(id);
            // A file block: "Als Tab zu" with the other file blocks of its connection.
            if st.file_tabs().is_some() {
                let dock = self.dock_menu_rows(id);
                rows.extend(dock.into_iter().skip(usize::from(rows.is_empty())));
            }
            let run_as = self.run_as_menu_rows(id);
            // The separator only between own entries and "Benutzer wechseln …".
            rows.extend(run_as.into_iter().skip(usize::from(rows.is_empty())));
            return rows;
        }
        if !self.blocks.has_term(&id) {
            return Vec::new();
        }
        let row = |label: Text, icon, cmd| MenuRow {
            label: Some(label),
            icon,
            shortcut: String::new(),
            cmd: Some(cmd),
        };
        match self.session.spec(id) {
            Some(BlockSpec::Terminal {
                connection: Connection::Local,
                ..
            }) => {
                let mut rows = vec![row(
                    t::blocks::menu_open_dir_here(),
                    "folder-open",
                    MenuCmd::OpenDirectory(Some(id)),
                )];
                // The same shell in the same folder as administrator (Windows only).
                if crate::admin::supported() {
                    rows.push(row(
                        t::admin::menu_terminal_here(),
                        "shield-halved",
                        MenuCmd::AdminTerminalHere(id),
                    ));
                }
                rows
            }
            // The remote machine through its helper.
            Some(BlockSpec::Terminal {
                connection: Connection::Ssh { name },
                ..
            }) => vec![
                row(
                    t::blocks::menu_open_dir_here_host(name.as_str()),
                    "folder-open",
                    MenuCmd::OpenDirectory(Some(id)),
                ),
                row(
                    t::blocks::menu_system_of_host(name.as_str()),
                    "chart-line",
                    MenuCmd::OpenSystem(Some(id)),
                ),
                row(
                    t::blocks::menu_processes_of_host(name.as_str()),
                    "list",
                    MenuCmd::OpenProcesses(Some(id)),
                ),
            ]
            .into_iter()
            // Durable sessions.
            .chain(self.durable_menu_rows(id))
            // Another user in a new block.
            .chain(self.run_as_menu_rows(id))
            .chain(link_menu_rows(id, self.can_disconnect_block(id)))
            .collect(),
            Some(BlockSpec::Terminal {
                connection: Connection::Wsl { .. },
                ..
            }) => link_menu_rows(id, self.can_disconnect_block(id))
                .into_iter()
                // Nothing before them: no leading separator.
                .skip(1)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// "Als Tab zu" (a heading, then a row per file block of the same connection in the window;
    /// the menu has no submenus) for file block `id`; nothing without such blocks.
    fn dock_menu_rows(&self, id: BlockId) -> Vec<MenuRow> {
        let targets = self.block_dock_targets(id);
        if targets.is_empty() {
            return Vec::new();
        }
        let mut rows = vec![
            MenuRow::sep(),
            MenuRow {
                label: Some(t::files::block_menu_dock_to()),
                icon: "",
                shortcut: String::new(),
                cmd: None,
            },
        ];
        for (b, title) in targets {
            rows.push(MenuRow {
                // The title of another block is data (file name, connection).
                label: Some(Text::data(title)),
                icon: "file-import",
                shortcut: String::new(),
                cmd: Some(MenuCmd::DockFileBlock(id, b)),
            });
        }
        rows
    }

    /// The menu of the chip "connected" / "disconnected" / "connecting": "Trennen" and "Neu verbinden",
    /// both always there (what is not possible now is greyed out). Empty for blocks without a link.
    pub(crate) fn link_chip_rows(&self, id: BlockId) -> Vec<MenuRow> {
        match self.session.spec(id) {
            Some(BlockSpec::Terminal {
                connection: Connection::Ssh { .. } | Connection::Wsl { .. },
                ..
            }) => link_chip_rows(id, self.can_disconnect_block(id)),
            _ => Vec::new(),
        }
    }

    /// The menu of the chip "durable": "Dauerhafte Sitzung ausschalten".
    pub(crate) fn durable_chip_rows(&self, id: BlockId) -> Vec<MenuRow> {
        // Same entry as in the block menu, without its leading separator.
        self.durable_menu_rows(id).into_iter().skip(1).collect()
    }

    /// Whether "Trennen" does something for block `id`: its session is attached (durable) or its
    /// program runs.
    pub(crate) fn can_disconnect_block(&self, id: BlockId) -> bool {
        self.blocks.term(&id).is_some_and(|b| match b.durable() {
            Some(d) if d.is_live() => d.is_attached(),
            _ => b.is_running(),
        })
    }

    /// Whether the block has a block menu.
    pub(crate) fn has_block_menu(&self, id: BlockId) -> bool {
        !self.block_menu_rows(id).is_empty()
    }

    /// An entry of a view menu was chosen.
    pub(crate) fn view_menu_item(&mut self, id: BlockId, item: u32) {
        if item == crate::run_as_ui::ITEM_RUN_AS {
            self.open_user_dialog(id);
            return;
        }
        self.with_view(id, |st, h| st.top_mut().menu_item(h, item));
    }

    /// "Speichern" in the close question: saves the unsaved files of `plan`, closes when done.
    pub(crate) fn save_then_close(&mut self, plan: crate::closing::ClosePlan, unsaved: &[BlockId]) {
        self.save_unsaved(unsaved);
        self.close_after_save = Some(plan);
    }

    /// Closes what waited for saving once all saves worked; a failed save cancels closing.
    fn finish_close_after_save(&mut self) {
        let Some(blocks) = self.close_after_save.as_ref().map(|p| p.blocks.clone()) else {
            return;
        };
        match self.saves_done(&blocks) {
            None => {}
            Some(true) => {
                if let Some(plan) = self.close_after_save.take() {
                    self.close_or_ask_sessions(plan);
                }
            }
            Some(false) => {
                self.close_after_save = None;
                self.notify(NoticeSource::Files, true, t::blocks::not_all_saved());
            }
        }
    }

    /// Runs what the views queued (end of the window's frame).
    pub(crate) fn run_view_actions(&mut self, area: Rect, m: &Metrics, ppp: f32) {
        self.finish_close_after_save();
        for (id, action) in std::mem::take(&mut self.pending_views) {
            match action {
                ViewAction::Open(v) => {
                    if let Some(st) = self.blocks.view_mut(&id) {
                        st.push(v);
                    }
                }
                ViewAction::Close => {
                    let popped = self.blocks.view_mut(&id).and_then(ViewStack::pop);
                    if let Some(mut v) = popped {
                        let mut host = Host {
                            app: self,
                            block: id,
                            actions: Vec::new(),
                        };
                        v.close(&mut host);
                    }
                }
                ViewAction::CloseBlock => self.close_block(id),
                ViewAction::Recreate => {
                    self.drop_view(id);
                    self.create_view(id);
                }
                // Taken by the tabs of a file block; a view elsewhere has no tab to close.
                ViewAction::CloseFileTab => {}
                ViewAction::RunAs(act) => self.run_as_act(id, act),
                ViewAction::OpenInFileBlock { files, source } => {
                    self.open_files_routed(files, source, None, area, m, ppp);
                }
                ViewAction::NewTerminal { cwd } => self.open_terminal_in(&cwd, area, m, ppp),
                ViewAction::Menu { rows, at } => {
                    if rows.iter().any(|r| r.cmd.is_some()) {
                        let at = menu_anchor(at, crate::menu::height(&rows), area);
                        self.win.menu = Some(Menu::new(&rows));
                        self.win.menu_block = Some((id, at));
                        self.win.menu_rows = rows;
                    }
                }
            }
        }
    }

    /// Adds `spec` as a new block next to the active block and focuses it (`opening.rs`).
    pub(crate) fn add_view_block(&mut self, spec: BlockSpec, area: Rect, m: &Metrics, ppp: f32) {
        self.open_beside(spec, area, m, ppp);
    }

    /// "Verzeichnis öffnen": a directory block in the working directory of the local terminal
    /// block `from`, otherwise in the home folder. A reported network path (OSC 7) opens only
    /// after a question in the block: a forged report (`cat` of a file, a remote shell) must
    /// not make Windows connect to a server unasked.
    pub(crate) fn open_directory_block(
        &mut self,
        from: Option<BlockId>,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let cwd = from.and_then(|id| match self.session.spec(id) {
            Some(BlockSpec::Terminal {
                connection: Connection::Local,
                cwd: Some(c),
                ..
            }) => Some(c.clone()),
            _ => None,
        });
        if let Some(dir) = cwd.and_then(|c| crate::ipc::shell_dir(&c)) {
            let origin = crate::ipc::Origin::ShellCwd;
            self.open_directory_from(dir, origin, area, m, ppp);
            return;
        }
        let source = self.source_for_new_block(from);
        if !source.is_local() {
            // An SSH block: its reported folder on that machine, else the home folder there
            // (empty: the directory view takes the home folder the helper reports).
            let dir = self.remote_cwd(from).unwrap_or_default();
            let spec = BlockSpec::directory(dir).with_source(source);
            self.add_view_block(spec, area, m, ppp);
            return;
        }
        // The home folder of this machine.
        let Some(src) = self.source(&source) else {
            return;
        };
        let spec = BlockSpec::directory(src.home_dir()).with_source(source);
        self.add_view_block(spec, area, m, ppp);
    }

    /// "Neues Terminal hier als Administrator": the shell of local terminal `from` in its working directory, as
    /// administrator, in a new block beside it. A reported network folder asks first, as for every local shell.
    pub(crate) fn open_admin_terminal_here(
        &mut self,
        from: BlockId,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let Some(BlockSpec::Terminal {
            profile,
            connection: Connection::Local,
            cwd,
            ..
        }) = self.session.spec(from)
        else {
            return;
        };
        let spec = BlockSpec::terminal(profile.clone())
            .with_cwd(cwd.clone())
            .with_admin(true);
        self.add_view_block(spec, area, m, ppp);
    }

    /// "Terminal hier öffnen": a local terminal with the default shell in `cwd`.
    fn open_terminal_in(&mut self, cwd: &str, area: Rect, m: &Metrics, ppp: f32) {
        let profile = self
            .config
            .default_shell()
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let spec = BlockSpec::terminal(profile).with_cwd(Some(cwd.to_owned()));
        self.add_view_block(spec, area, m, ppp);
    }
}

/// What a view gets in every call: the block it belongs to and a narrow way into the app
/// (everything but the views of this block). Actions are collected and run later.
///
/// The app itself stays private to this module (AA-12): views read and change it only through
/// the small methods below, grouped like the parts of the app they reach.
pub(crate) struct Host<'a> {
    app: &'a mut TangramApp,
    pub block: BlockId,
    /// Queued by [`Host::act`]; the tabs of a file block take theirs out (`files::tabs`).
    pub(super) actions: Vec<ViewAction>,
}

impl Host<'_> {
    /// Queues `a` for the end of the frame.
    pub fn act(&mut self, a: ViewAction) {
        self.actions.push(a);
    }

    /// The whole app, for tests that check how the views live inside it.
    #[cfg(test)]
    pub(crate) fn app_for_tests(&mut self) -> &mut TangramApp {
        self.app
    }

    // ----- configuration and waking -----------------------------------------------------------

    /// The configuration in force (read only).
    pub fn config(&self) -> &tangram_config::Config {
        &self.app.config
    }

    /// The function that wakes the window from another thread (for worker threads and jobs).
    pub fn waker(&self) -> tangram_term::Waker {
        self.app.waker.clone()
    }

    // ----- clipboard --------------------------------------------------------------------------

    /// Puts `text` on the clipboard (nothing happens without a clipboard or when it fails, as
    /// with a copy in the terminal).
    pub fn clipboard_set(&mut self, text: String) {
        if let Some(cb) = self.app.clipboard.as_mut() {
            let _ = cb.set_text(text);
        }
    }

    /// The text on the clipboard (`None`: no clipboard, no text or reading failed).
    pub fn clipboard_get(&mut self) -> Option<String> {
        self.app
            .clipboard
            .as_mut()
            .and_then(|cb| cb.get_text().ok())
    }

    // ----- transfers --------------------------------------------------------------------------

    /// Starts a transfer shown in this block (`conns`: the SSH connections of its source and
    /// target); the window wakes as it progresses. `Err`: the text for the banner.
    pub fn start_transfer(
        &mut self,
        verb: crate::transfers::Verb,
        spec: tangram_fs::transfer::TransferSpec,
        into_block: bool,
        conns: Vec<tangram_ssh::ConnectionKey>,
    ) -> Result<(), Text> {
        let waker = self.waker();
        self.app.transfers.start(
            self.block,
            None,
            verb,
            spec,
            into_block,
            conns,
            Arc::new(move || waker()),
        )
    }

    /// The running transfers of this block (oldest first).
    pub fn transfers(&mut self) -> impl Iterator<Item = &mut crate::transfers::Job> {
        self.app.transfers.of_block(self.block)
    }

    /// The results of the finished transfers of this block (each only once).
    pub fn take_transfers_done(&mut self) -> Vec<crate::transfers::Outcome> {
        self.app.transfers.take_done(self.block)
    }

    // ----- dragging ---------------------------------------------------------------------------

    /// Whether something is being dragged (a tab, a block, entries, a file tab).
    pub fn dragging(&self) -> bool {
        self.app.drag.is_some()
    }

    /// What is being dragged (`None`: nothing).
    pub fn drag_kind(&self) -> Option<crate::dnd::DragKind> {
        self.app.drag.as_ref().map(|d| d.kind)
    }

    /// Starts dragging entries of this (directory) block at `pos`.
    pub fn start_file_drag(&mut self, files: crate::dnd::FileDrag, pos: egui::Pos2) {
        self.app.start_file_drag(self.block, files, pos);
    }

    /// The pointer in this window while dragged entries move (see
    /// [`TangramApp::file_drag_pos`]).
    pub fn file_drag_pos(&self) -> Option<egui::Pos2> {
        self.app.file_drag_pos()
    }

    /// Starts dragging the inner tab `uid` (file `name`) of this file block at `pos`.
    pub fn start_file_tab_drag(&mut self, uid: u64, name: String, pos: egui::Pos2) {
        self.app.start_file_tab_drag(self.block, uid, name, pos);
    }

    /// The pointer in this window while an inner tab of this block is dragged and has moved.
    pub fn file_tab_drag_pos(&self) -> Option<egui::Pos2> {
        let d = self.app.drag.as_ref()?;
        if !matches!(d.kind, crate::dnd::DragKind::FileTab(b, _) if b == self.block) || !d.moved {
            return None;
        }
        self.app.drag_pos_here()
    }

    // ----- RDP (`rdp.rs`; every call acts on this block) --------------------------------------

    /// Ties this block to the RDP session state of `connection` (when the view is made).
    pub fn rdp_attach(&mut self, connection: &str) {
        self.app.rdp_attach(self.block, connection);
    }

    /// The RDP state of this block, if it has one.
    pub fn rdp_block(&self) -> Option<&crate::rdp::RdpBlock> {
        self.app.rdp.blocks.get(&self.block)
    }

    /// The RDP state of this block to change (size, connect request).
    pub fn rdp_block_mut(&mut self) -> Option<&mut crate::rdp::RdpBlock> {
        self.app.rdp.blocks.get_mut(&self.block)
    }

    /// Whether the program draws with a software adapter (WARP; see `RdpBlocks::software`).
    pub fn rdp_software(&self) -> bool {
        self.app.rdp.software
    }

    /// "Verbinden".
    pub fn rdp_connect(&mut self) {
        self.app.rdp_connect(self.block);
    }

    /// "Trennen".
    pub fn rdp_disconnect(&mut self) {
        self.app.rdp_disconnect(self.block);
    }

    /// "Neu verbinden".
    pub fn rdp_reconnect(&mut self) {
        self.app.rdp_reconnect(self.block);
    }

    /// "Strg+Alt+Entf senden".
    pub fn rdp_ctrl_alt_del(&self) {
        self.app.rdp_ctrl_alt_del(self.block);
    }

    /// Full screen of this block on, or off if it is on.
    pub fn rdp_full_toggle(&mut self) {
        self.app.rdp_full_toggle(self.block);
    }

    /// The view closes: the session of this block ends.
    pub fn rdp_close(&mut self) {
        self.app.rdp_close(self.block);
    }

    // ----- window -----------------------------------------------------------------------------

    /// Whether views may take keys now (see [`TangramApp::views_have_keyboard`]).
    pub fn views_have_keyboard(&self) -> bool {
        self.app.views_have_keyboard()
    }

    /// Whether the pointer may reach the blocks (see [`TangramApp::views_have_pointer`]).
    pub fn views_have_pointer(&self) -> bool {
        self.app.views_have_pointer()
    }

    /// Whether a dialog of this block (password, question) is open over it.
    pub fn has_dialog(&self) -> bool {
        self.app.dialog_of(self.block).is_some()
    }

    /// Areas drawn over the blocks last frame (notices); clicks there do not reach a block.
    pub fn overlays(&self) -> Vec<Rect> {
        self.app.win.overlays.clone()
    }

    /// Whether an egui input field or drop-down has the keyboard in this frame (it gets the
    /// typed text itself).
    pub fn field_focus(&self) -> bool {
        self.app.win.field_focus
    }

    /// `text` with the first keyboard shortcut of `action` in parentheses (tooltips).
    pub fn with_shortcut(&self, text: Text, action: &str) -> Text {
        self.app.with_shortcut(text, action)
    }

    /// Opens the settings (at `section`).
    pub fn open_settings(&mut self, section: Option<crate::settings::SectionId>) {
        self.app.open_settings(section);
    }

    // ----- connections block (state with the block, `ConnHost::Block`) -----------------------

    /// Makes sure the connections state of this block exists.
    pub fn conn_open(&mut self) {
        self.app
            .blocks
            .conn_or_insert_with(ConnHost::Block(self.block), Default::default);
    }

    /// Draws the connections list of this block (see [`TangramApp::conn_body`]).
    pub fn conn_paint(
        &mut self,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Option<Duration> {
        self.app.conn_body(ui, g, active, now)
    }

    /// A key for the connections list of this block with block zoom `zoom`. Returns whether it
    /// was used and the zoom afterwards (a `block:zoom-*` shortcut run from there changes it).
    pub fn conn_key(&mut self, k: &KeyPress, zoom: u16) -> (bool, u16) {
        // While the view is taken out of the block's views, the zoom shortcuts change
        // `taken_view_zoom` instead.
        self.app.taken_view_zoom = Some((self.block, zoom));
        let used = self.app.conn_key(
            ConnHost::Block(self.block),
            k.key,
            k.physical,
            k.mods,
            k.area,
            &k.m,
            k.ppp,
            k.now,
        );
        let zoom = self.app.taken_view_zoom.take().map_or(zoom, |(_, z)| z);
        (used, zoom)
    }

    /// Typed text for the connections list of this block.
    pub fn conn_text(&mut self, text: &str) {
        if let Some(v) = self.app.blocks.conn_mut(ConnHost::Block(self.block)) {
            v.text(text);
        }
    }

    /// The block closes: its connections state goes.
    pub fn conn_close(&mut self) {
        self.app.blocks.take_conn(ConnHost::Block(self.block));
    }

    // ----- file tabs (`filetabs.rs`) ----------------------------------------------------------

    /// Whether this block is in a normal window, so that a tab of it can go into a block of
    /// its own.
    pub fn file_tab_room_beside(&self) -> bool {
        self.app.file_tab_room_beside(self.block)
    }

    /// The other file blocks in this block's window that a tab with file `path` on `source`
    /// can move into, with their titles (see [`TangramApp::file_tab_targets`]).
    pub fn file_tab_targets(&self, source: &Source, path: &str) -> Vec<(BlockId, String)> {
        self.app.file_tab_targets(self.block, source, path)
    }

    /// The action whose keys close a file tab (see [`TangramApp::tab_close_action`]).
    pub fn tab_close_action(&self, shown: bool) -> &'static str {
        self.app.tab_close_action(shown)
    }

    // ----- sources and streams ----------------------------------------------------------------

    /// The handle of `source`, shared by all views of it (see [`TangramApp::source`]).
    pub fn source(&mut self, source: &Source) -> Option<Arc<SourceHandle>> {
        self.app.source(source)
    }

    /// The feed of a stream (output of `tt view`) being shown; `None`: gone (see
    /// [`TangramApp::take_stream_feed`]).
    pub fn take_stream_feed(&mut self, live: u64) -> Option<Arc<super::log::stream::Feed>> {
        self.app.take_stream_feed(live)
    }

    /// The network question of this block was answered with "Öffnen" for all its paths: its
    /// views are made as usual from now on (`netask.rs`).
    pub fn net_question_answered(&mut self) {
        self.app.blocks.clear_net_ask(&self.block);
        self.act(ViewAction::Recreate);
    }
}

/// The source of a view block opened from a block with `spec` (see
/// [`TangramApp::source_for_new_block`]).
pub(crate) fn source_from(spec: Option<&BlockSpec>) -> Source {
    match spec {
        Some(BlockSpec::Terminal {
            connection: Connection::Ssh { name },
            run_as,
            ..
        }) => Source::remote(name.clone()).with_run_as(run_as.clone()),
        // A remote view block hands on its machine (and user) the same way.
        Some(spec) => match spec.source() {
            Some(src @ Source::Remote { .. }) => src.clone(),
            _ => Source::Local,
        },
        None => Source::Local,
    }
}

/// The views for `spec` (not a terminal). `None`: a source in it is not available.
fn make_stack(host: &mut Host, spec: &BlockSpec) -> Option<ViewStack> {
    if let Some(ask) = net_question(host, spec) {
        return Some(ViewStack::new(Box::new(ask)));
    }
    // All sources first: nothing starts unless the whole block can show.
    let src = match spec.source() {
        Some(s) => Some(host.source(s)?),
        None => None,
    };
    // A log or file opened from a directory: the directory below.
    let below = match spec {
        BlockSpec::Log { below: Some(b), .. } | BlockSpec::File { below: Some(b), .. } => {
            match b.as_ref() {
                d @ BlockSpec::Directory { source, .. } => Some((d, host.source(source)?)),
                _ => None,
            }
        }
        _ => None,
    };
    // A remote block: until its helper answers, a placeholder shows where it stands
    // and keeps the spec; the views are made once it is ready (`poll_remote_views`).
    let remote = src
        .iter()
        .chain(below.as_ref().map(|(_, d)| d))
        .find(|s| s.link().is_some())
        .cloned();
    if let Some(r) = remote {
        let all_ready = src
            .iter()
            .chain(below.as_ref().map(|(_, d)| d))
            .all(|s| s.state() == super::remote::LinkState::Ready);
        if !all_ready {
            let mut stack = ViewStack::new(Box::new(super::remote_ui::RemoteWait::new(
                spec.clone(),
                r.clone(),
            )));
            stack.set_remote(r, true);
            return Some(stack);
        }
        let mut stack = make_views(host, spec, src, below)?;
        stack.set_remote(r, false);
        return Some(stack);
    }
    make_views(host, spec, src, below)
}

/// The question instead of the views if the block must ask before it touches its network paths
/// of this machine: a directory opened from the shell's report or a widget (`net_questions`), a
/// block restored from the saved state (`opening.rs`). The block keeps asking until "Öffnen",
/// also when its views are made again; then they are made as usual (`ViewAction::Recreate`).
fn net_question(host: &mut Host, spec: &BlockSpec) -> Option<super::netask::NetAsk> {
    use super::netask::{NetAsk, NetAskFrom};
    let block = host.block;
    if let BlockSpec::Directory {
        path,
        source: tangram_layout::Source::Local,
        ..
    } = spec
        && host.app.take_net_question(path)
    {
        host.app.blocks.set_net_ask(block, NetAskFrom::Shell);
    }
    let from = host.app.blocks.net_ask(&block)?;
    let paths = crate::opening::network_paths(spec, &crate::ipc::is_network_path);
    if paths.is_empty() {
        host.app.blocks.clear_net_ask(&block);
        return None;
    }
    Some(NetAsk::new(spec.clone(), paths, from))
}

/// The views of a block whose sources are there.
fn make_views(
    host: &mut Host,
    spec: &BlockSpec,
    src: Option<Arc<SourceHandle>>,
    below: Option<(&BlockSpec, Arc<SourceHandle>)>,
) -> Option<ViewStack> {
    let root: Box<dyn BlockContent> = match (spec, src) {
        (BlockSpec::Connections { zoom_percent }, _) => {
            Box::new(ConnContent::new(host, *zoom_percent))
        }
        (BlockSpec::Rdp { connection }, _) => Box::new(super::rdp::RdpView::new(host, connection)),
        (BlockSpec::Directory { .. }, Some(src)) => Box::new(DirView::new(src, spec)),
        (BlockSpec::System { .. }, Some(src)) => Box::new(super::sys::SystemView::new(src, spec)),
        (BlockSpec::Processes { .. }, Some(src)) => Box::new(super::sys::ProcView::new(src, spec)),
        (BlockSpec::Log { .. }, Some(src)) => Box::new(LogView::new(host, src, spec)),
        // The output of `tt view`: lines from its feed; filtering runs on this computer's
        // worker threads.
        (BlockSpec::Stream { live, .. }, None) => {
            let local = host.source(&tangram_layout::Source::Local)?;
            let feed = host.take_stream_feed(*live);
            Box::new(LogView::stream(host, local, spec, feed))
        }
        // A file opened in a directory block: that file on top of the directory.
        (BlockSpec::File { file, .. }, Some(src)) if below.is_some() => {
            super::files::restore(host, src, file)
        }
        // A file block of its own: its files in inner tabs.
        (BlockSpec::File { .. }, Some(src)) => {
            let (files, active) = spec.file_tabs()?;
            Box::new(super::files::tabs::FileTabs::restore(
                host, src, &files, active,
            ))
        }
        _ => return None,
    };
    Some(match below {
        Some((d, dsrc)) => {
            let mut stack = ViewStack::new(Box::new(DirView::new(dsrc, d)));
            stack.push(root);
            stack
        }
        None => ViewStack::new(root),
    })
}

/// Where a context menu of height `h` hangs (the window menu opens 2 points below the anchor):
/// below the pointer `at` if it fits into `area`, otherwise above it, at least inside `area`.
fn menu_anchor(at: Rect, h: f32, area: Rect) -> Rect {
    let below = at.max.y + 2.0;
    if below + h <= area.max.y {
        return at;
    }
    let top = (at.min.y - h).min(area.max.y - h).max(area.min.y);
    Rect::from_min_size(egui::pos2(at.min.x, top - 2.0), egui::Vec2::ZERO)
}

/// Whether the "back" side button of the mouse was pressed over block `g` in this frame.
fn side_back_pressed(ui: &egui::Ui, g: &BlockGeom) -> bool {
    use super::dir::{HistoryStep, history_step};
    ui.input(|i| {
        i.events.iter().any(|e| {
            matches!(e, egui::Event::PointerButton { pos, button, pressed: true, .. }
                if g.rect.contains(*pos) && history_step(*button) == Some(HistoryStep::Back))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Vec2, pos2};

    #[test]
    fn context_menus_flip_up_near_the_bottom() {
        let area = Rect::from_min_max(pos2(0.0, 40.0), pos2(800.0, 600.0));
        let at = |y| Rect::from_min_size(pos2(100.0, y), Vec2::ZERO);
        // Fits below: unchanged.
        assert_eq!(menu_anchor(at(100.0), 300.0, area), at(100.0));
        // Near the bottom: the menu ends at the pointer.
        let r = menu_anchor(at(550.0), 300.0, area);
        assert_eq!(r.min.y + 2.0, 250.0);
        // Taller than the space above as well: starts at the top of the area.
        let r = menu_anchor(at(300.0), 700.0, area);
        assert_eq!(r.min.y + 2.0, 40.0);
    }
}

/// "Trennen" and "Neu verbinden" at the end of the menu of an SSH or WSL block, after a
/// separator. Both act on block `id` only. "Trennen" is greyed out when there is nothing to end.
pub(crate) fn link_menu_rows(id: BlockId, can_disconnect: bool) -> Vec<MenuRow> {
    vec![
        MenuRow::sep(),
        if can_disconnect {
            MenuRow {
                label: Some(t::blocks::menu_disconnect()),
                icon: "link-slash",
                shortcut: String::new(),
                cmd: Some(MenuCmd::BlockDisconnect(id)),
            }
        } else {
            MenuRow::disabled(
                t::blocks::menu_disconnect(),
                "link-slash",
                DisabledReason::NoConnectionOfItsOwn,
            )
        },
        MenuRow {
            label: Some(t::blocks::menu_reconnect()),
            icon: "arrow-rotate-right",
            shortcut: String::new(),
            cmd: Some(MenuCmd::BlockReconnect(id)),
        },
    ]
}

/// The two entries of the link chip menu: the rows of [`link_menu_rows`] without the separator.
pub(crate) fn link_chip_rows(id: BlockId, can_disconnect: bool) -> Vec<MenuRow> {
    link_menu_rows(id, can_disconnect)
        .into_iter()
        .skip(1)
        .collect()
}

#[cfg(test)]
mod link_menu_tests {
    use super::*;

    #[test]
    fn chip_menu_has_both_entries_and_greys_out_what_is_not_possible() {
        let id = BlockId(3);
        let labels = |rows: &[MenuRow]| -> Vec<String> {
            rows.iter()
                .map(|r| {
                    r.label
                        .as_ref()
                        .map_or_else(String::new, |l| l.resolve_in(tangram_i18n::Lang::De))
                })
                .collect()
        };
        let on = link_chip_rows(id, true);
        assert_eq!(labels(&on), ["Trennen", "Neu verbinden"]);
        assert!(on.iter().all(MenuRow::selectable));
        let off = link_chip_rows(id, false);
        assert_eq!(labels(&off), ["Trennen", "Neu verbinden"]);
        assert!(!off[0].selectable(), "disconnect is greyed out");
        assert!(off[1].selectable());
    }

    fn labels(rows: &[MenuRow]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                r.label
                    .as_ref()
                    .map_or_else(String::new, |l| l.resolve_in(tangram_i18n::Lang::De))
            })
            .collect()
    }

    #[test]
    fn running_block_can_disconnect_and_reconnect() {
        let id = BlockId(7);
        let rows = link_menu_rows(id, true);
        assert_eq!(labels(&rows), ["", "Trennen", "Neu verbinden"]);
        assert_eq!(rows[0].cmd, None);
        assert_eq!(rows[1].cmd, Some(MenuCmd::BlockDisconnect(id)));
        assert_eq!(rows[2].cmd, Some(MenuCmd::BlockReconnect(id)));
        assert!(rows[1].selectable() && rows[2].selectable());
    }

    #[test]
    fn ended_block_greys_out_disconnect_only() {
        let rows = link_menu_rows(BlockId(7), false);
        assert_eq!(labels(&rows), ["", "Trennen", "Neu verbinden"]);
        assert!(!rows[1].selectable());
        assert!(matches!(rows[1].cmd, Some(MenuCmd::Disabled(_))));
        assert!(rows[2].selectable());
    }
}

/// The fixed group of block commands (see `block_command_rows`) for block `id`; every row names
/// that block, so it works whichever block has the focus.
fn block_command_rows_for(
    id: BlockId,
    km: &tangram_config::Keymap,
    detached: bool,
    magnified: bool,
    terminal: bool,
    close_closes_only_a_tab: bool,
    can_move_to_new_tab: bool,
) -> Vec<MenuRow> {
    let row = |icon, label: Text, action: Option<&str>, op| MenuRow {
        label: Some(label),
        icon,
        shortcut: action
            .and_then(|a| km.bindings_for(a).first().map(ToString::to_string))
            .unwrap_or_default(),
        cmd: Some(MenuCmd::Block(id, op)),
    };
    let mut rows = Vec::new();
    if detached {
        // The slim window has no neighbours to split from or magnify over.
        rows.push(row("window-restore", t::block::dock(), None, BlockOp::Dock));
    } else {
        rows.push(row(
            "table-columns",
            t::block::split_right(),
            Some("block:split-right"),
            BlockOp::SplitRight,
        ));
        rows.push(row(
            "grip-lines",
            t::block::split_down(),
            Some("block:split-down"),
            BlockOp::SplitDown,
        ));
        rows.push(row(
            if magnified { "compress" } else { "expand" },
            if magnified {
                t::block::unmagnify()
            } else {
                t::block::magnify()
            },
            Some("block:magnify"),
            BlockOp::Magnify,
        ));
        rows.push(row(
            "arrow-up-right-from-square",
            t::block::undock(),
            None,
            BlockOp::Undock,
        ));
        // Alone in its tab of this window: nothing to move (the row says so).
        rows.push(if can_move_to_new_tab {
            row(
                "square-plus",
                t::block::to_new_tab(),
                Some("block:to-new-tab"),
                BlockOp::ToNewTab,
            )
        } else {
            MenuRow::disabled(
                t::block::to_new_tab(),
                "square-plus",
                crate::menu::DisabledReason::OnlyBlockOfTab,
            )
        });
    }
    // Search bar and clearing belong to terminals.
    if terminal {
        rows.push(row(
            "magnifying-glass",
            t::menu::find(),
            Some("term:find"),
            BlockOp::Find,
        ));
        rows.push(row(
            "eraser",
            t::blocks::menu_clear(),
            Some("term:clear"),
            BlockOp::Clear,
        ));
    }
    rows.push(row(
        "xmark",
        t::block::close(),
        (!close_closes_only_a_tab).then_some("block:close"),
        BlockOp::Close,
    ));
    rows
}

/// The rows of the "⋯" button of a narrow header: the commands whose buttons folded into it
/// (split right / down, magnify, undock), in the order of the block menu.
fn folded_rows(rows: Vec<MenuRow>) -> Vec<MenuRow> {
    rows.into_iter()
        .filter(|r| {
            matches!(
                r.cmd,
                Some(MenuCmd::Block(
                    _,
                    BlockOp::SplitRight | BlockOp::SplitDown | BlockOp::Magnify | BlockOp::Undock
                ))
            )
        })
        .collect()
}

#[cfg(test)]
mod block_command_tests {
    use super::*;
    use tangram_i18n::Lang;

    fn ops(rows: &[MenuRow]) -> Vec<(BlockOp, String)> {
        rows.iter()
            .map(|r| match r.cmd {
                Some(MenuCmd::Block(b, op)) => {
                    assert_eq!(b, BlockId(7), "every row names the block of the menu");
                    (op, r.shortcut.clone())
                }
                _ => panic!("not a block command: {r:?}"),
            })
            .collect()
    }

    #[test]
    fn terminal_gets_all_commands_with_keys() {
        let km = tangram_config::Keymap::defaults();
        let rows = block_command_rows_for(BlockId(7), &km, false, false, true, false, true);
        let o = ops(&rows);
        assert_eq!(o.len(), 8);
        assert_eq!(o[0], (BlockOp::SplitRight, "Alt+D".to_string()));
        // Next to "Undock", no default key.
        assert_eq!(o[4], (BlockOp::ToNewTab, String::new()));
        assert_eq!(o[7], (BlockOp::Close, "Alt+W".to_string()));
        assert_eq!(
            rows[2].label.as_ref().unwrap().resolve_in(Lang::En),
            "Magnify"
        );
    }

    #[test]
    fn view_block_has_no_find_or_clear_and_magnified_offers_unmagnify() {
        let km = tangram_config::Keymap::defaults();
        let rows = block_command_rows_for(BlockId(7), &km, false, true, false, false, true);
        let o = ops(&rows);
        assert!(
            !o.iter()
                .any(|(op, _)| matches!(op, BlockOp::Find | BlockOp::Clear))
        );
        assert_eq!(
            rows[2].label.as_ref().unwrap().resolve_in(Lang::En),
            "Un-magnify"
        );
    }

    #[test]
    fn file_block_with_tabs_closes_the_block_but_shows_no_key() {
        let km = tangram_config::Keymap::defaults();
        let rows = block_command_rows_for(BlockId(7), &km, false, false, false, true, true);
        let close = ops(&rows).pop().unwrap();
        assert_eq!(close, (BlockOp::Close, String::new()));
    }

    #[test]
    fn the_more_button_offers_the_folded_buttons_of_its_block() {
        let km = tangram_config::Keymap::defaults();
        let rows = folded_rows(block_command_rows_for(
            BlockId(7),
            &km,
            false,
            false,
            true,
            false,
            true,
        ));
        let o: Vec<BlockOp> = ops(&rows).into_iter().map(|x| x.0).collect();
        assert_eq!(
            o,
            vec![
                BlockOp::SplitRight,
                BlockOp::SplitDown,
                BlockOp::Magnify,
                BlockOp::Undock
            ]
        );
    }

    #[test]
    fn a_block_alone_in_its_tab_has_the_new_tab_row_greyed_out() {
        let km = tangram_config::Keymap::defaults();
        let rows = block_command_rows_for(BlockId(7), &km, false, false, false, false, false);
        let row = &rows[4];
        assert_eq!(
            row.label.as_ref().unwrap().resolve_in(Lang::De),
            "In neuen Tab verschieben"
        );
        assert!(!row.selectable());
        assert_eq!(
            row.cmd,
            Some(MenuCmd::Disabled(
                crate::menu::DisabledReason::OnlyBlockOfTab
            ))
        );
    }

    #[test]
    fn detached_window_offers_dock_and_close_only() {
        let km = tangram_config::Keymap::defaults();
        let rows = block_command_rows_for(BlockId(7), &km, true, false, false, false, true);
        let o: Vec<BlockOp> = ops(&rows).into_iter().map(|x| x.0).collect();
        assert_eq!(o, vec![BlockOp::Dock, BlockOp::Close]);
    }
}
