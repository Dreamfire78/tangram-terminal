//! The "Processes" block: list (compact or detailed, optionally as tree) of the local
//! processes with sorting, search and terminating. Everything slow runs in a `SysWorker`
//! thread; the view only picks up results while painting.

mod model;
mod paint;

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, ProcSort};
use tangram_sys::{ErrorKind, Pending, ProcessInfo, Signal, SysError};

use self::model::ProcModel;
use crate::menu::{DisabledReason, MenuCmd, MenuRow};
use crate::style::Tone;
use crate::tiles::BlockGeom;
use crate::view::lineedit::{EditOutcome, LineEdit};
use crate::view::source::SourceHandle;
use crate::view::{BlockContent, Chip, Host, KeyPress, Painted, ViewAction};

/// Time between two snapshots of the process list.
const POLL: Duration = Duration::from_secs(2);
/// Time until the second snapshot after opening (CPU load needs two).
const FIRST_POLL: Duration = Duration::from_millis(600);

/// Entries of the block menu and the context menu.
mod item {
    pub const COPY_PID: u32 = 1;
    pub const COPY_COMMAND: u32 = 2;
    pub const KILL: u32 = 3;
    pub const KILL_TREE: u32 = 4;
    pub const FIND: u32 = 5;
    pub const COMPACT: u32 = 6;
    pub const DETAILED: u32 = 7;
    pub const TREE: u32 = 8;
}

/// A message above the list.
#[derive(Debug, Clone)]
pub(super) struct Banner {
    pub text: Text,
    pub error: bool,
}

/// The question before terminating.
#[derive(Debug, Clone)]
pub(super) struct Ask {
    pub pid: u32,
    pub name: String,
    pub tree: bool,
    /// Processes that end in total (1 without tree).
    pub count: usize,
    /// Focused button (0 = terminate, 1 = cancel).
    pub focus: usize,
}

/// Outcome of a terminate job.
enum Killed {
    One(Result<(), SysError>),
    Tree(Result<tangram_sys::TreeReport, SysError>),
}

pub(crate) struct ProcView {
    /// Whose processes; its job thread is shared by all "Processes" blocks of it.
    src: Arc<SourceHandle>,
    poll_job: Option<Pending<Result<Vec<ProcessInfo>, SysError>>>,
    next_poll: Instant,
    polled: bool,
    kill_job: Option<(Pending<Killed>, String, u32)>,
    pub(super) model: ProcModel,
    pub(super) detailed: bool,
    pub(super) filter: Option<LineEdit>,
    pub(super) filter_focus: bool,
    pub(super) filter_scroll: f32,
    pub(super) scroll: f32,
    pub(super) page_rows: usize,
    pub(super) list_rect: egui::Rect,
    pub(super) banner: Option<Banner>,
    pub(super) ask: Option<Ask>,
    /// Error of the last snapshot (shown instead of an empty list).
    pub(super) error: Option<Text>,
    /// Block zoom in percent.
    zoom: u16,
    /// Column widths set by dragging the column edges (unzoomed points); they live as long as the block.
    pub(super) widths: paint::ColWidths,
}

impl ProcView {
    pub fn new(src: Arc<SourceHandle>, spec: &BlockSpec) -> Self {
        let (detailed, tree, sort, descending, zoom) = match spec {
            BlockSpec::Processes {
                detailed,
                tree,
                sort,
                descending,
                zoom_percent,
                ..
            } => (*detailed, *tree, *sort, *descending, *zoom_percent),
            _ => (
                false,
                false,
                ProcSort::Name,
                false,
                tangram_layout::DEFAULT_ZOOM_PERCENT,
            ),
        };
        Self {
            src,
            poll_job: None,
            next_poll: Instant::now(),
            polled: false,
            kill_job: None,
            model: ProcModel::new(sort, descending, tree, detailed),
            detailed,
            filter: None,
            filter_focus: false,
            filter_scroll: 0.0,
            scroll: 0.0,
            page_rows: 10,
            list_rect: egui::Rect::ZERO,
            banner: None,
            ask: None,
            error: None,
            zoom,
            widths: paint::ColWidths::default(),
        }
    }

    fn set_detailed(&mut self, on: bool) {
        self.detailed = on;
        self.model.set_detailed(on);
        // The columns of the detailed view vanish: do not stay sorted by one of them.
        if !on
            && matches!(
                self.model.sort,
                ProcSort::Command | ProcSort::Started | ProcSort::Threads | ProcSort::Parent
            )
        {
            self.model.set_sort(ProcSort::Name, false);
        }
    }

    /// Picks up finished jobs and starts the next snapshot when it is due. Returns when to
    /// paint again.
    fn poll(&mut self, now: Instant) -> Option<Duration> {
        if let Some(job) = &self.poll_job
            && let Some(r) = job.try_take()
        {
            self.poll_job = None;
            match r {
                Ok(list) => {
                    self.error = None;
                    self.model.set_procs(list);
                }
                Err(e) => self.error = Some(t::sys::list_failed(error_text(&e))),
            }
            self.next_poll = now + if self.polled { POLL } else { FIRST_POLL };
            self.polled = true;
        }
        if let Some((job, name, pid)) = &self.kill_job
            && let Some(done) = job.try_take()
        {
            let (name, pid) = (name.clone(), *pid);
            self.kill_job = None;
            self.banner = Some(kill_banner(&name, pid, done));
            // Show the effect soon.
            self.next_poll = now;
        }
        if self.poll_job.is_none() && now >= self.next_poll {
            self.poll_job = Some(self.src.sys().run(|s| s.processes()));
        }
        if self.poll_job.is_some() || self.kill_job.is_some() {
            // The worker wakes the window when it is done.
            None
        } else {
            Some(self.next_poll.saturating_duration_since(now))
        }
    }

    // ----- actions ---------------------------------------------------------------------------

    /// Asks before terminating the selected process (or its tree).
    pub(super) fn ask_kill(&mut self, tree: bool) {
        let Some(p) = self.model.selected_proc() else {
            return;
        };
        let (pid, name) = (p.pid, p.name.clone());
        let own = self.own_pids();
        let list = if tree {
            self.model.subtree(pid)
        } else {
            Vec::new()
        };
        if own.contains(&pid) || list.iter().any(|q| own.contains(&q.pid)) {
            let text = match self.src.host() {
                Some(h) => t::sys::own_remote(Text::data(h.to_owned())),
                None => t::sys::own_self(),
            };
            self.banner = Some(Banner { text, error: true });
            return;
        }
        self.ask = Some(Ask {
            pid,
            name,
            tree,
            count: if tree { list.len() } else { 1 },
            focus: 1,
        });
    }

    pub(super) fn confirm_kill(&mut self) {
        let Some(a) = self.ask.take() else {
            return;
        };
        let (pid, tree) = (a.pid, a.tree);
        let job = self.src.sys().run(move |s| {
            if tree {
                Killed::Tree(s.terminate_tree(pid, Signal::Kill))
            } else {
                Killed::One(s.terminate(pid, Signal::Kill))
            }
        });
        self.kill_job = Some((job, a.name, pid));
    }

    /// The processes never offered for terminating: this program, or on a remote machine the helper, the
    /// helper of the durable sessions and the session daemon.
    fn own_pids(&self) -> Vec<u32> {
        self.src.own_pids()
    }

    /// The machine the processes run on, for the question before terminating (`None`: here).
    pub(super) fn machine(&self) -> Option<&str> {
        self.src.host()
    }

    pub(super) fn open_filter(&mut self) {
        if self.filter.is_none() {
            self.filter = Some(LineEdit::new(""));
        }
        self.filter_focus = true;
    }

    pub(super) fn close_filter(&mut self) {
        self.filter = None;
        self.filter_focus = false;
        self.model.set_filter("");
    }

    fn copy_text(host: &mut Host, text: String) {
        if let Some(cb) = host.app.clipboard.as_mut() {
            let _ = cb.set_text(text);
        }
    }

    fn run_item(&mut self, host: &mut Host, it: u32) {
        match it {
            item::COPY_PID => {
                if let Some(pid) = self.model.selected() {
                    Self::copy_text(host, pid.to_string());
                }
            }
            item::COPY_COMMAND => {
                if let Some(p) = self.model.selected_proc() {
                    Self::copy_text(host, p.command.clone());
                }
            }
            item::KILL => self.ask_kill(false),
            item::KILL_TREE => self.ask_kill(true),
            item::FIND => self.open_filter(),
            item::COMPACT => self.set_detailed(false),
            item::DETAILED => self.set_detailed(true),
            item::TREE => {
                self.set_detailed(true);
                let on = !self.model.as_tree;
                self.model.set_as_tree(on);
            }
            _ => {}
        }
    }

    /// Rows of the context menu (for the selected process, if any) and the block menu.
    pub(super) fn context_rows(&self, block: BlockId, on_process: bool) -> Vec<MenuRow> {
        let mut v = Vec::new();
        if on_process && let Some(p) = self.model.selected_proc() {
            v.push(menu_row(
                block,
                t::sys::menu_copy_pid(),
                "copy",
                item::COPY_PID,
                None,
            ));
            if !p.command.is_empty() {
                v.push(menu_row(
                    block,
                    t::sys::menu_copy_command(),
                    "copy",
                    item::COPY_COMMAND,
                    None,
                ));
            }
            // The own process cannot be terminated: greyed-out entries say why.
            let own = self.own_pids();
            v.push(MenuRow::sep());
            if own.contains(&p.pid) {
                v.push(MenuRow::disabled(
                    t::sys::menu_end(),
                    "circle-xmark",
                    if self.src.host().is_some() {
                        DisabledReason::OwnProcessRemote
                    } else {
                        DisabledReason::OwnProcessSelf
                    },
                ));
            } else {
                v.push(menu_row(
                    block,
                    t::sys::menu_end(),
                    "circle-xmark",
                    item::KILL,
                    Some(t::sys::shortcut_del()),
                ));
            }
            if self.detailed {
                if self
                    .model
                    .subtree(p.pid)
                    .iter()
                    .any(|q| own.contains(&q.pid))
                {
                    v.push(MenuRow::disabled(
                        t::sys::menu_end_tree(),
                        "sitemap",
                        DisabledReason::OwnProcessTree,
                    ));
                } else {
                    v.push(menu_row(
                        block,
                        t::sys::menu_end_tree(),
                        "sitemap",
                        item::KILL_TREE,
                        None,
                    ));
                }
            }
            v.push(MenuRow::sep());
        }
        v.push(menu_row(
            block,
            t::sys::menu_find(),
            "magnifying-glass",
            item::FIND,
            Some(t::sys::shortcut_find()),
        ));
        v
    }

    fn key_filter(&mut self, host: &mut Host, k: &KeyPress) -> Option<bool> {
        let f = self.filter.as_mut()?;
        let ctrl = k.mods.ctrl && !k.mods.alt;
        match k.key {
            // Esc leaves the field, the filter stays; a further Esc closes it.
            egui::Key::Escape | egui::Key::Tab | egui::Key::Enter => {
                self.filter_focus = false;
                return Some(true);
            }
            egui::Key::ArrowUp | egui::Key::ArrowDown | egui::Key::PageUp | egui::Key::PageDown => {
                return None;
            }
            egui::Key::C if ctrl => {
                let s = f.selected_text().to_owned();
                if !s.is_empty() {
                    Self::copy_text(host, s);
                }
                return Some(true);
            }
            egui::Key::X if ctrl => {
                if let Some(s) = f.cut() {
                    Self::copy_text(host, s);
                    let t = f.text().to_owned();
                    self.model.set_filter(&t);
                }
                return Some(true);
            }
            _ => {}
        }
        match f.key(k.key, k.mods) {
            EditOutcome::Ignored => None,
            EditOutcome::Changed => {
                let t = f.text().to_owned();
                self.model.set_filter(&t);
                Some(true)
            }
            _ => Some(true),
        }
    }
}

/// A menu row of this view.
fn menu_row(
    block: BlockId,
    label: Text,
    icon: &'static str,
    it: u32,
    shortcut: Option<Text>,
) -> MenuRow {
    MenuRow {
        label: Some(label),
        icon,
        shortcut: shortcut.map(|s| s.resolve()).unwrap_or_default(),
        cmd: Some(MenuCmd::View(block, it)),
    }
}

/// How a process is named in messages: `"name" (PID 1)`.
fn who(name: &str, pid: u32) -> Text {
    t::sys::who(Text::data(name.to_owned()), pid)
}

fn kill_banner(name: &str, pid: u32, done: Killed) -> Banner {
    let who = who(name, pid);
    match done {
        Killed::One(Ok(())) => Banner {
            text: t::sys::ended(who),
            error: false,
        },
        Killed::One(Err(e)) | Killed::Tree(Err(e)) => Banner {
            text: t::sys::end_failed(error_text(&e), who),
            error: true,
        },
        Killed::Tree(Ok(r)) if r.failed.is_empty() => {
            let others = r.terminated.len().saturating_sub(1);
            Banner {
                text: if others == 0 {
                    t::sys::ended(who)
                } else {
                    t::sys::tree_ended(others, who)
                },
                error: false,
            }
        }
        Killed::Tree(Ok(r)) => {
            let first = r
                .failed
                .first()
                .map(|(p, e)| t::sys::pid_reason(*p, error_text(e)))
                .unwrap_or_else(|| Text::data(""));
            Banner {
                text: t::sys::tree_partial(r.terminated.len(), r.failed.len(), first),
                error: true,
            }
        }
    }
}

/// Text of a failure, by its kind (the English detail of the error stays in the logs).
pub(super) fn error_text(e: &SysError) -> Text {
    match e.kind {
        ErrorKind::NotFound => t::sys::err_not_found(),
        ErrorKind::PermissionDenied => t::sys::err_denied(),
        ErrorKind::InvalidArgument => t::sys::err_protected(),
        ErrorKind::Unsupported => t::sys::err_unsupported(),
        ErrorKind::Disconnected => t::sys::err_disconnected(),
        ErrorKind::Other => match e.os_code {
            Some(c) => t::sys::err_os(c),
            None => t::sys::err_unknown(),
        },
    }
}

impl BlockContent for ProcView {
    fn chip(&self) -> Option<Chip> {
        Some(Chip {
            // `Chip` holds a `&'static str`; fixed catalog text.
            label: t::sys::chip(),
            tone: Tone::System,
        })
    }

    fn title(&self) -> String {
        t::sys::title_processes().resolve()
    }

    fn tooltip(&self) -> String {
        match self.machine() {
            Some(h) => t::sys::tooltip_processes_remote(Text::data(h.to_owned())).resolve(),
            None => t::sys::tooltip_processes().resolve(),
        }
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        let mut v = self.context_rows(block, true);
        v.push(MenuRow::sep());
        v.push(menu_row(
            block,
            t::sys::menu_compact(),
            "list",
            item::COMPACT,
            None,
        ));
        v.push(menu_row(
            block,
            t::sys::menu_detailed(),
            "table-list",
            item::DETAILED,
            None,
        ));
        v.push(menu_row(
            block,
            t::sys::menu_tree_toggle(),
            "sitemap",
            item::TREE,
            None,
        ));
        v
    }

    fn menu_item(&mut self, host: &mut Host, it: u32) {
        self.run_item(host, it);
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        let wait = self.poll(now);
        paint::paint(self, host, ui, g, active);
        Painted { wait }
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        use egui::Key;
        let m = k.mods;
        if let Some(a) = &mut self.ask {
            match k.key {
                Key::Escape => self.ask = None,
                Key::Tab | Key::ArrowLeft | Key::ArrowRight => a.focus = 1 - a.focus.min(1),
                Key::Enter | Key::Space => {
                    if a.focus == 0 {
                        self.confirm_kill();
                    } else {
                        self.ask = None;
                    }
                }
                _ => return m.is_none(),
            }
            return true;
        }
        if self.filter_focus
            && let Some(used) = self.key_filter(host, k)
        {
            return used;
        }
        let plain = !m.ctrl && !m.alt;
        let page = self.page_rows.max(1) as isize;
        match k.key {
            Key::ArrowUp if plain => self.model.move_selection(-1),
            Key::ArrowDown if plain => self.model.move_selection(1),
            Key::PageUp if plain => self.model.move_selection(-page),
            Key::PageDown if plain => self.model.move_selection(page),
            Key::Home if plain => self.model.move_selection(-(isize::MAX / 2)),
            Key::End if plain => self.model.move_selection(isize::MAX / 2),
            Key::ArrowRight if plain && self.model.is_tree() => {
                if let Some(pid) = self.model.selected() {
                    self.model.set_open(pid, true);
                }
            }
            Key::ArrowLeft if plain && self.model.is_tree() => {
                if let Some(pid) = self.model.selected()
                    && !self.model.set_open(pid, false)
                    && let Some(r) = self.model.parent_row()
                {
                    self.model.select_row(r);
                }
            }
            Key::Delete if plain => self.ask_kill(false),
            Key::F if m.ctrl && !m.alt && !m.shift => self.open_filter(),
            Key::F10 if m.shift && !m.ctrl && !m.alt => {
                let rows = self.context_rows(host.block, self.model.selected().is_some());
                if let Some(at) = paint::cursor_menu_anchor(self) {
                    host.act(ViewAction::Menu { rows, at });
                }
            }
            Key::Escape if plain => {
                if self.filter.is_some() {
                    self.close_filter();
                } else if self.banner.is_some() {
                    self.banner = None;
                } else {
                    self.model.select(None);
                }
            }
            _ => return false,
        }
        true
    }

    fn text(&mut self, host: &mut Host, text: &str) {
        let _ = host;
        if self.ask.is_some() || !self.filter_focus {
            return;
        }
        if let Some(f) = &mut self.filter {
            f.insert(text);
            let t = f.text().to_owned();
            self.model.set_filter(&t);
        }
    }

    fn spec(&self) -> Option<BlockSpec> {
        Some(BlockSpec::Processes {
            detailed: self.detailed,
            tree: self.model.as_tree,
            sort: self.model.sort,
            descending: self.model.descending,
            source: self.src.source().clone(),
            zoom_percent: self.zoom,
        })
    }

    fn zoom_percent(&self) -> Option<u16> {
        Some(self.zoom)
    }

    fn set_zoom(&mut self, old: u16, new: u16) {
        self.rescale(f32::from(new) / f32::from(old.max(1)));
        self.zoom = new;
    }

    fn rescale(&mut self, ratio: f32) {
        // The scroll position is in points: keep the same rows in view.
        self.scroll *= ratio;
    }

    fn close(&mut self, _host: &mut Host) {
        self.poll_job = None;
        self.kill_job = None;
    }
}
