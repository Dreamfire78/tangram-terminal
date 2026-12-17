//! Inner tabs of a file block of its own: one block shows several files, each in its
//! own file view (editor, Markdown, table, picture, log, info), mixed as needed.
//!
//! [`FileTabs`] is the bottom view of every [`BlockSpec::File`] block without a directory below
//! (also with a single file): it forwards everything to the view of the active tab and draws a
//! tab bar above it once two or more files are open. Views of a tab ask the block to replace them
//! ("Öffnen als Log": [`ViewAction::Close`] then [`ViewAction::Open`]) or to close their tab
//! ([`ViewAction::CloseFileTab`]); [`FileTabs`] takes these actions out of the queue and does
//! that inside the block, so the views stay as they are.
//!
//! The spec of the block holds all files in tab order and the active one
//! ([`BlockSpec::file_block`]). Moving a tab to another block takes its view as it is (unsaved
//! changes, cursor, undo) – see `filetabs.rs` of the app.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use eframe::egui::{self, Align2, FontFamily, FontId, Id, Pos2, Rect, Sense, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::{BlockId, BlockSpec, FileView, OpenFile, StreamTab};

use super::super::source::SourceHandle;
use super::super::{
    BlockContent, Chip, HeaderToggle, Host, KeyPress, Painted, ViewAction, ViewStack,
};
use crate::app::{BUTTON_HOVER, HEADER_TEXT, STRONG_TEXT};
use crate::filetabs::FileTabOp;
use crate::menu::{MenuCmd, MenuRow};
use crate::palette::{AppColor, Tok};
use crate::tiles::{BlockGeom, Icon, paint_icon};

/// Height of the tab bar.
pub(crate) const BAR_H: f32 = 28.0;
const TAB_MIN_W: f32 = 90.0;
const TAB_MAX_W: f32 = 190.0;
const PAD: f32 = 4.0;
const CLOSE_SIZE: f32 = 16.0;
/// Width of the "all files" button at the right of a bar whose tabs do not fit.
const LIST_W: f32 = 24.0;

/// `text` shortened with "…" so that it is at most `max_w` wide (`width` measures a string);
/// unchanged when it fits. Cuts at character boundaries.
fn fit_text(text: &str, max_w: f32, width: impl Fn(&str) -> f32) -> String {
    if width(text) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |n: usize| -> String { chars[..n].iter().collect::<String>() + "\u{2026}" };
    // Longest prefix that fits with the ellipsis (binary search; widths grow with length).
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if width(&cut(mid)) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    cut(lo)
}

/// Whether the tabs (`n` of width `tab_w`) do not fit in `avail`.
fn overflows(n: usize, tab_w: f32, avail: f32) -> bool {
    tab_w * n as f32 > avail + 0.5
}

/// One file of the block.
struct FileTab {
    /// Serial of the tab (stays when the tab moves to another block; menu commands name it).
    uid: u64,
    view: Box<dyn BlockContent>,
}

/// A new tab serial.
fn next_uid() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Something done in the tab bar (applied after drawing).
enum BarCmd {
    Activate(usize),
    Close(u64),
    Menu(u64, Rect),
    /// The "all files" button: its menu opens at this point.
    List(Rect),
    Drag(u64, Pos2),
}

/// The files of a file block in tabs (see the module docs).
pub(crate) struct FileTabs {
    src: Arc<SourceHandle>,
    tabs: Vec<FileTab>,
    active: usize,
    /// Horizontal scroll offset of the tab bar.
    scroll: f32,
    /// Scroll the active tab into view at the next frame.
    show_active: bool,
    /// The tab drawn last frame (another one now: it is told it is shown again).
    painted: Option<u64>,
    /// Tab `uid` shows an output stream whose command still runs and waits for "Schließen".
    ask_close: Option<u64>,
    /// While one of this block's tabs is dragged over its bar: the gap it would be dropped in
    /// (before tab `n`; `n` = count: at the end). Set by the last paint.
    drop_slot: Option<usize>,
}

/// The index tab `from` gets when dropped in gap `slot` (before tab `slot` of `n`; `n` = at the
/// end) of the bar as it is; `None` if it stays where it is.
fn reorder_target(from: usize, slot: usize, n: usize) -> Option<usize> {
    let slot = slot.min(n);
    let to = if slot > from { slot - 1 } else { slot };
    (from < n && to != from).then_some(to)
}

/// Whether closing `view` (a tab) asks first because its command still runs (output of
/// `tt view`), as a terminal with a running program would (`window.confirm_close_terminal`).
/// The keys of the question before a running output stream closes and what each answers (`true`: close the
/// tab): the one table of the key handling ([`close_key`]) and of the key hints ([`close_key_hints`]).
const CLOSE_KEYS: [(egui::Key, bool); 2] = [(egui::Key::Enter, true), (egui::Key::Escape, false)];

/// The answer a key gives (Enter only without modifiers).
fn close_key(key: egui::Key, no_mods: bool) -> Option<bool> {
    CLOSE_KEYS
        .iter()
        .find(|(k, close)| *k == key && (no_mods || !*close))
        .map(|(_, close)| *close)
}

fn close_key_hints() -> Vec<crate::dialog_keys::KeyHint> {
    CLOSE_KEYS
        .iter()
        .map(|(k, close)| {
            let does = if *close {
                t::closing::close()
            } else {
                t::window::cancel()
            };
            crate::dialog_keys::KeyHint::new(*k, does)
        })
        .collect()
}

fn asks_running(host: &Host, view: &dyn BlockContent) -> bool {
    view.running_command().is_some_and(|p| {
        crate::closing::asks(
            host.app.config.settings.window.confirm_close_terminal,
            &crate::closing::TermActivity::Running(p),
        )
    })
}

impl FileTabs {
    /// The block with these views as tabs (at least one), `active` shown.
    pub(crate) fn new(
        src: Arc<SourceHandle>,
        views: Vec<Box<dyn BlockContent>>,
        active: usize,
    ) -> Self {
        let tabs: Vec<FileTab> = views
            .into_iter()
            .map(|view| FileTab {
                uid: next_uid(),
                view,
            })
            .collect();
        let active = active.min(tabs.len().saturating_sub(1));
        Self {
            src,
            tabs,
            active,
            scroll: 0.0,
            show_active: true,
            painted: None,
            ask_close: None,
            drop_slot: None,
        }
    }

    /// The tabs of a stored block (after a restart): every file as remembered.
    pub(crate) fn restore(
        host: &mut Host,
        src: Arc<SourceHandle>,
        files: &[OpenFile],
        active: usize,
    ) -> Self {
        let views = files
            .iter()
            .map(|f| super::restore(host, src.clone(), f))
            .collect();
        Self::new(src, views, active)
    }

    /// Where the files are.
    pub(crate) fn source(&self) -> &Arc<SourceHandle> {
        &self.src
    }

    /// Whether a tab shows the output of `tt view` (its lines are not in any file).
    pub(crate) fn has_streams(&self) -> bool {
        self.tabs
            .iter()
            .any(|t| tab_file(t.view.as_ref()).is_some_and(|f| f.is_stream()))
    }

    pub(crate) fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Index of the shown tab.
    pub(crate) fn active(&self) -> usize {
        self.active
    }

    /// Serials of the tabs in order.
    pub(crate) fn uids(&self) -> Vec<u64> {
        self.tabs.iter().map(|t| t.uid).collect()
    }

    fn index_of(&self, uid: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.uid == uid)
    }

    /// File and state of tab `uid` as it would be stored.
    pub(crate) fn file_of(&self, uid: u64) -> Option<OpenFile> {
        self.tabs
            .iter()
            .find(|t| t.uid == uid)
            .and_then(|t| tab_file(t.view.as_ref()))
    }

    /// Name of tab `uid` (the file name, for the label of a drag; the title of an output stream).
    pub(crate) fn name_of(&self, uid: u64) -> Option<String> {
        let f = self.file_of(uid)?;
        if f.is_stream() {
            return self
                .tabs
                .iter()
                .find(|t| t.uid == uid)
                .map(|t| t.view.title());
        }
        Some(self.src.style().file_name(&f.path).unwrap_or(f.path))
    }

    /// The tab showing `path`, if any (paths of a Windows machine without case and with either
    /// separator). Output streams have no path: they never match, every stream is a tab of its own.
    pub(crate) fn position_of_path(&self, path: &str) -> Option<usize> {
        if path.is_empty() {
            return None;
        }
        let windows = self.src.style() == tangram_fs::PathStyle::Windows;
        self.tabs.iter().position(|t| {
            tab_file(t.view.as_ref())
                .is_some_and(|f| !f.is_stream() && same_path(windows, &f.path, path))
        })
    }

    /// The tab showing `path` in the view `view` (`Auto`: the view by file type), if any: the same
    /// file in another view is another tab (`tt view` of a file open in the editor shows it
    /// as Markdown in a second tab).
    pub(crate) fn position_of_file(&self, path: &str, view: FileView) -> Option<usize> {
        if path.is_empty() || view == FileView::Stream {
            return None;
        }
        let style = self.src.style();
        let windows = style == tangram_fs::PathStyle::Windows;
        let name = style.file_name(path).unwrap_or_default();
        let wanted = super::kind::resolve(view, &name, None);
        self.tabs.iter().position(|t| {
            tab_file(t.view.as_ref()).is_some_and(|f| {
                !f.is_stream()
                    && same_path(windows, &f.path, path)
                    && super::kind::resolve(f.view, &name, None) == wanted
            })
        })
    }

    /// Shows tab `uid` (an entry of the list of all files).
    pub(crate) fn show(&mut self, uid: u64) {
        if let Some(i) = self.index_of(uid) {
            self.activate(i);
        }
    }

    /// Shows tab `i`.
    pub(crate) fn activate(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
            self.show_active = true;
        }
    }

    /// Shows the next (`delta` 1) or previous (-1) tab, round.
    pub(crate) fn step(&mut self, delta: isize) {
        let n = self.tabs.len() as isize;
        if n > 1 {
            self.activate((self.active as isize + delta).rem_euclid(n) as usize);
        }
    }

    /// Opens `file` as a tab and shows it; a tab with the same file in the same view is only
    /// shown (no second one), the same file in another view gets a tab of its own. The file is
    /// on this block's source. Returns the index of the tab.
    pub(crate) fn open(&mut self, host: &mut Host, file: OpenFile) -> usize {
        if let Some(i) = self.position_of_file(&file.path, file.view) {
            self.activate(i);
            return i;
        }
        let view = super::restore(host, self.src.clone(), &file);
        self.insert(view)
    }

    /// Adds `view` as the last tab and shows it.
    pub(crate) fn insert(&mut self, view: Box<dyn BlockContent>) -> usize {
        let i = self.push(view);
        self.activate(i);
        i
    }

    /// The gap a dragged tab of this block would be dropped in (see `drop_slot`), taken: a
    /// release uses it once.
    pub(crate) fn take_drop_slot(&mut self) -> Option<usize> {
        self.drop_slot.take()
    }

    /// Moves tab `uid` to gap `slot` (before tab `slot`; `len()`: at the end) of the bar. The
    /// shown tab stays shown. Returns whether the order changed.
    pub(crate) fn reorder(&mut self, uid: u64, slot: usize) -> bool {
        let Some(from) = self.index_of(uid) else {
            return false;
        };
        let Some(to) = reorder_target(from, slot, self.tabs.len()) else {
            return false;
        };
        let shown = self.tabs.get(self.active).map(|t| t.uid);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(u) = shown
            && let Some(i) = self.index_of(u)
        {
            self.active = i;
        }
        self.show_active = true;
        true
    }

    /// Takes tab `uid` out of the block as it is (to move it); never the last tab.
    pub(crate) fn take(&mut self, uid: u64) -> Option<Box<dyn BlockContent>> {
        if self.tabs.len() < 2 {
            return None;
        }
        let i = self.index_of(uid)?;
        let tab = self.tabs.remove(i);
        self.after_removal(i);
        Some(tab.view)
    }

    /// Takes all tabs out as they are, in order, with the index of the shown one (the whole block
    /// docks into another file block). The block is empty afterwards and goes away.
    pub(crate) fn take_all(&mut self) -> (Vec<Box<dyn BlockContent>>, usize) {
        let active = self.active;
        let views = self.tabs.drain(..).map(|t| t.view).collect();
        self.active = 0;
        self.painted = None;
        (views, active)
    }

    /// Takes the views of another file block of the same connection as tabs; `active` (an index
    /// into `views`) is shown afterwards. A file that is open here already does not get a second
    /// tab, but unsaved changes are never lost: changes only in the incoming view replace the
    /// tab's view in place; changes on both sides keep both tabs. Returns the views not needed
    /// (the caller closes them).
    pub(crate) fn absorb(
        &mut self,
        views: Vec<Box<dyn BlockContent>>,
        active: usize,
    ) -> Vec<Box<dyn BlockContent>> {
        let mut spare = Vec::new();
        let mut show = None;
        for (n, view) in views.into_iter().enumerate() {
            let existing = tab_file(view.as_ref()).and_then(|f| self.position_of_path(&f.path));
            let at = match existing {
                None => self.push(view),
                Some(i) if view.unsaved().is_none() => {
                    spare.push(view);
                    i
                }
                Some(i) if self.tabs[i].view.unsaved().is_none() => {
                    let old = std::mem::replace(
                        &mut self.tabs[i],
                        FileTab {
                            uid: next_uid(),
                            view,
                        },
                    );
                    spare.push(old.view);
                    i
                }
                // Unsaved changes on both sides: both stay.
                Some(_) => self.push(view),
            };
            if n == active {
                show = Some(at);
            }
        }
        if let Some(i) = show {
            self.activate(i);
        }
        spare
    }

    /// Adds `view` as the last tab (not shown); returns its index.
    fn push(&mut self, view: Box<dyn BlockContent>) -> usize {
        self.tabs.push(FileTab {
            uid: next_uid(),
            view,
        });
        self.tabs.len() - 1
    }

    /// The active index after tab `i` went: the tab on its right (or the new last one).
    fn after_removal(&mut self, i: usize) {
        if i < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        self.show_active = true;
    }

    /// Closes tab `uid` (its "×", middle click, menu, `block:file-tab-close`): asks first if it
    /// has unsaved changes (the tab is shown for the question). The last tab closes the block
    /// with the block's own question.
    pub(crate) fn request_close(&mut self, host: &mut Host, uid: u64) {
        let Some(i) = self.index_of(uid) else {
            return;
        };
        if self.tabs.len() == 1 {
            host.act(ViewAction::CloseBlock);
            return;
        }
        if self.tabs[i].view.unsaved().is_some() {
            self.activate(i);
        } else if asks_running(host, self.tabs[i].view.as_ref()) {
            // An output stream whose command runs: the tab is shown with the question.
            self.activate(i);
            self.ask_close = Some(uid);
            return;
        }
        self.forward(host, i, |v, h| v.close_tab(h));
    }

    /// The answer to the question before closing a running output stream: "Schließen" closes
    /// the tab (its command ends), otherwise nothing happens.
    fn answer_close(&mut self, host: &mut Host, close: bool) {
        let Some(uid) = self.ask_close.take() else {
            return;
        };
        if !close {
            return;
        }
        match self.index_of(uid) {
            Some(_) if self.tabs.len() == 1 => host.act(ViewAction::CloseBlock),
            Some(i) => self.remove_at(host, i),
            None => {}
        }
    }

    /// The question over the shown tab before its running output stream closes (modal inside
    /// the block, like the question about unsaved changes).
    fn paint_close_ask(&mut self, host: &mut Host, ui: &egui::Ui, body: Rect, block: BlockId) {
        use super::super::ui as vui;
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let programs = tab.view.running_command().unwrap_or_default();
        let entry = crate::closing::TermEntry {
            block,
            title: tab.view.title(),
            activity: crate::closing::TermActivity::Running(programs),
        };
        let text = crate::closing::block_guard_text(&entry);
        let p = ui.painter_at(body);
        p.rect_filled(body, 0.0, egui::Color32::from_black_alpha(90));
        let w = (body.width() - 32.0).clamp(160.0, 460.0);
        let galley = p.layout_t(&text, vui::font(14.0), vui::TEXT.c(), w - 32.0);
        let hint = crate::dialog_keys::layout(&p, &close_key_hints(), vui::DIM.c(), w - 32.0);
        let hint_h = hint.as_ref().map_or(0.0, |h| h.size().y + 8.0);
        let h = galley.size().y + 32.0 + 40.0 + hint_h;
        let card = Rect::from_center_size(body.center(), vec2(w, h));
        let radius = crate::style::round(crate::style::RADIUS);
        p.rect_filled(card, radius, vui::PANEL.c());
        p.rect_stroke(
            card,
            radius,
            egui::Stroke::new(1.0, vui::PANEL_BORDER),
            egui::StrokeKind::Inside,
        );
        // Clicks outside the card do nothing (block the view below).
        let _ = ui.interact(
            body,
            Id::unique(("file-tab-ask-block", block.0)),
            Sense::click_and_drag(),
        );
        p.galley(card.min + vec2(16.0, 16.0), galley, vui::TEXT.c());
        let mut x = card.min.x + 16.0;
        let y = card.max.y - 16.0 - 28.0 - hint_h;
        let mut chosen = None;
        let buttons = [(true, t::closing::close()), (false, t::window::cancel())];
        for (i, (close, label)) in buttons.iter().enumerate() {
            let bw = vui::button_width(&p, label);
            let r = Rect::from_min_size(pos2(x, y), vec2(bw, 28.0));
            x += bw + 8.0;
            if vui::button(
                ui,
                &p,
                r,
                Id::unique(("file-tab-ask", block.0, i)),
                label,
                *close,
                i == 0,
                true,
            ) {
                chosen = Some(*close);
            }
        }
        if let Some(h) = hint {
            p.galley(
                pos2(card.min.x + 16.0, card.max.y - 16.0 - h.size().y),
                h,
                vui::DIM.c(),
            );
        }
        if let Some(close) = chosen {
            self.answer_close(host, close);
            ui.ctx().request_repaint();
        }
    }

    /// "Andere schließen": every other tab without unsaved changes closes; of those with unsaved
    /// changes the first one is shown with the question (the others stay open).
    pub(crate) fn close_others(&mut self, host: &mut Host, uid: u64) {
        if self.index_of(uid).is_none() {
            return;
        }
        // Unsaved changes and running output streams ask first.
        let quiet =
            |t: &FileTab| t.view.unsaved().is_none() && !asks_running(host, t.view.as_ref());
        let others: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.uid != uid && quiet(t))
            .map(|t| t.uid)
            .collect();
        for o in others {
            if let Some(i) = self.index_of(o) {
                self.remove_at(host, i);
            }
        }
        let quiet =
            |t: &FileTab| t.view.unsaved().is_none() && !asks_running(host, t.view.as_ref());
        let first_unsaved = self
            .tabs
            .iter()
            .find(|t| t.uid != uid && !quiet(t))
            .map(|t| t.uid);
        match first_unsaved {
            Some(u) => self.request_close(host, u),
            None => {
                if let Some(i) = self.index_of(uid) {
                    self.activate(i);
                }
            }
        }
    }

    /// Removes tab `i` and lets its view clean up.
    fn remove_at(&mut self, host: &mut Host, i: usize) {
        if i >= self.tabs.len() || self.tabs.len() < 2 {
            return;
        }
        let mut tab = self.tabs.remove(i);
        tab.view.close(host);
        self.after_removal(i);
    }

    /// Runs `f` on the view of tab `i` and handles what it asked the block to do with its tab:
    /// replace the view, close the tab. Other actions go to the app as usual.
    fn forward<R>(
        &mut self,
        host: &mut Host,
        i: usize,
        f: impl FnOnce(&mut dyn BlockContent, &mut Host) -> R,
    ) -> R {
        let before = host.actions.len();
        let r = f(self.tabs[i].view.as_mut(), host);
        let queued: Vec<ViewAction> = host.actions.drain(before..).collect();
        let Translated {
            replace,
            add,
            close,
            rest,
        } = translate(queued);
        host.actions.extend(rest);
        for v in replace {
            if let Some(tab) = self.tabs.get_mut(i) {
                let mut old = std::mem::replace(&mut tab.view, v);
                old.close(host);
            }
        }
        for v in add {
            self.insert(v);
        }
        if close {
            if self.tabs.len() > 1 {
                self.remove_at(host, i);
            } else {
                host.act(ViewAction::CloseBlock);
            }
        }
        r
    }

    /// Runs `f` on the view of the shown tab (see [`Self::forward`]).
    fn on_active<R: Default>(
        &mut self,
        host: &mut Host,
        f: impl FnOnce(&mut dyn BlockContent, &mut Host) -> R,
    ) -> R {
        if self.tabs.is_empty() {
            return R::default();
        }
        let i = self.active.min(self.tabs.len() - 1);
        self.forward(host, i, f)
    }

    fn shown(&self) -> Option<&dyn BlockContent> {
        self.tabs
            .get(self.active)
            .or(self.tabs.last())
            .map(|t| t.view.as_ref())
    }

    /// Context menu of tab `uid`.
    fn menu_rows(&self, host: &Host, block: BlockId, uid: u64) -> Vec<MenuRow> {
        let row = |label: Text, icon: &'static str, op: FileTabOp, shortcut: String| MenuRow {
            label: Some(label),
            icon,
            shortcut,
            cmd: Some(MenuCmd::FileTab(block, uid, op)),
        };
        let mut rows = Vec::new();
        if self.tabs.len() > 1 && host.app.file_tab_room_beside(block) {
            rows.push(row(
                t::files::tab_menu_own_block(),
                "up-right-from-square",
                FileTabOp::ToNewBlock,
                String::new(),
            ));
        }
        let targets = match self.file_of(uid) {
            Some(f) if self.tabs.len() > 1 => {
                host.app.file_tab_targets(block, self.src.source(), &f.path)
            }
            _ => Vec::new(),
        };
        if !targets.is_empty() {
            rows.push(MenuRow {
                label: Some(t::files::tab_menu_move_to()),
                icon: "",
                shortcut: String::new(),
                cmd: None,
            });
            for (b, title) in targets {
                // The title of another block is data (file name, connection).
                rows.push(row(
                    Text::data(title),
                    "file-import",
                    FileTabOp::MoveTo(b),
                    String::new(),
                ));
            }
        }
        if !rows.is_empty() {
            rows.push(MenuRow::sep());
        }
        let shown = self.index_of(uid) == Some(self.active);
        let close_keys = host
            .app
            .config
            .keymap
            .bindings_for(host.app.tab_close_action(shown))
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        rows.push(row(
            t::files::tab_menu_close(),
            "xmark",
            FileTabOp::Close,
            close_keys,
        ));
        if self.tabs.len() > 1 {
            rows.push(row(
                t::files::tab_menu_close_others(),
                "",
                FileTabOp::CloseOthers,
                String::new(),
            ));
        }
        rows
    }

    /// Menu of all files of the block (for the bar that overflows): the shown one has a check mark.
    fn list_rows(&self, block: BlockId) -> Vec<MenuRow> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| MenuRow {
                label: Some(Text::data(tab.view.title())),
                icon: if i == self.active { "check" } else { "" },
                shortcut: String::new(),
                cmd: Some(MenuCmd::FileTab(block, tab.uid, FileTabOp::Show)),
            })
            .collect()
    }

    /// Draws the tab bar in `bar` and returns what the user did.
    fn paint_bar(&mut self, host: &Host, ui: &egui::Ui, bar: Rect, block: BlockId) -> Vec<BarCmd> {
        let mut cmds = Vec::new();
        let p = ui.painter().with_clip_rect(bar);
        p.rect_filled(bar, 0.0, Tok(AppColor::TitlebarBg));
        let n = self.tabs.len();
        let full = (bar.width() - 2.0 * PAD).max(0.0);
        let tab_w = (full / n.max(1) as f32).clamp(TAB_MIN_W, TAB_MAX_W);
        // Tabs that do not fit: a button at the right lists all files.
        let list = overflows(n, tab_w, full);
        let avail = if list { (full - LIST_W).max(0.0) } else { full };
        let max_scroll = (tab_w * n as f32 - avail).max(0.0);
        // The wheel over the bar scrolls it when the tabs do not fit.
        if max_scroll > 0.0 {
            let d = crate::inputs::view_wheel(ui, bar);
            let delta = if d.x != 0.0 { d.x } else { d.y };
            self.scroll -= delta;
        }
        if std::mem::take(&mut self.show_active) {
            let start = self.active as f32 * tab_w;
            if start < self.scroll {
                self.scroll = start;
            } else if start + tab_w > self.scroll + avail {
                self.scroll = start + tab_w - avail;
            }
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll);
        let clip = Rect::from_min_max(
            pos2(bar.min.x + PAD, bar.min.y),
            pos2(clip_right(bar, list), bar.max.y),
        );
        // A tab of this block dragged over its bar: the gap where it would go gets a mark.
        self.drop_slot = None;
        if let Some(d) = host.app.drag.as_ref()
            && matches!(d.kind, crate::dnd::DragKind::FileTab(b, _) if b == block)
            && d.moved
            && let Some(q) = host.app.drag_pos_here()
            && bar.contains(q)
        {
            let slot =
                (((q.x - clip.min.x + self.scroll) / tab_w).round().max(0.0) as usize).min(n);
            self.drop_slot = Some(slot);
            let x = (clip.min.x + slot as f32 * tab_w - self.scroll).clamp(clip.min.x, clip.max.x);
            p.line_segment(
                [pos2(x, bar.min.y + 3.0), pos2(x, bar.max.y - 3.0)],
                egui::Stroke::new(3.0, crate::app::ACCENT),
            );
        }
        let font = FontId::new(12.5, FontFamily::Proportional);
        if list {
            let r = Rect::from_min_max(
                pos2(bar.max.x - PAD - LIST_W, bar.min.y + 3.0),
                pos2(bar.max.x - PAD, bar.max.y),
            );
            let resp = ui
                .interact(r, Id::unique(("file-tab-list", block.0)), Sense::CLICK)
                .on_hover_t(t::files::tab_list_tip());
            if resp.hovered() {
                p.rect_filled(r, 3.0, BUTTON_HOVER);
            }
            let c = r.center() + vec2(0.0, 1.0);
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(c.x - 4.5, c.y - 2.5),
                    pos2(c.x + 4.5, c.y - 2.5),
                    pos2(c.x, c.y + 3.0),
                ],
                HEADER_TEXT.c(),
                egui::Stroke::NONE,
            ));
            if resp.clicked() {
                cmds.push(BarCmd::List(Rect::from_min_size(
                    pos2(r.min.x, r.max.y),
                    egui::Vec2::ZERO,
                )));
            }
        }
        let host_name = self.src.host().map(str::to_owned);
        for (i, tab) in self.tabs.iter().enumerate() {
            let x = clip.min.x + i as f32 * tab_w - self.scroll;
            let rect = Rect::from_min_max(
                pos2(x + 1.0, bar.min.y + 3.0),
                pos2(x + tab_w - 2.0, bar.max.y),
            );
            if !clip.intersects(rect) {
                continue;
            }
            let shown = rect.intersect(clip);
            let resp = ui.interact(
                shown,
                Id::unique(("file-tab", block.0, tab.uid)),
                Sense::click_and_drag(),
            );
            let active = i == self.active;
            let bg = if active {
                Tok(AppColor::TabActiveBg)
            } else if resp.hovered() {
                Tok(AppColor::TabHover)
            } else {
                Tok(AppColor::TabBg)
            };
            let pc = p.with_clip_rect(clip);
            pc.rect_filled(
                rect,
                egui::CornerRadius {
                    nw: 5,
                    ne: 5,
                    sw: 0,
                    se: 0,
                },
                bg,
            );
            // Tooltip: the full path (remote with the connection), like the block title.
            let mut tip = tab.view.tooltip();
            if let Some(h) = &host_name {
                tip = if tip.starts_with('/') {
                    format!("{h}:{tip}")
                } else {
                    format!("{h}\n{tip}")
                };
            }
            let resp = resp.on_hover_t(Text::data(tip));
            let close = Rect::from_center_size(
                pos2(rect.max.x - 5.0 - CLOSE_SIZE / 2.0, rect.center().y),
                vec2(CLOSE_SIZE, CLOSE_SIZE),
            );
            let show_close = (resp.hovered() || active) && clip.contains_rect(close);
            let mut close_clicked = false;
            if show_close {
                let tipc = host
                    .app
                    .with_shortcut(t::files::tab_close_tip(), host.app.tab_close_action(active));
                let c = ui
                    .interact(
                        close,
                        Id::unique(("file-tab-x", block.0, tab.uid)),
                        Sense::CLICK,
                    )
                    .on_hover_t(tipc);
                if c.hovered() {
                    pc.rect_filled(close, 3.0, BUTTON_HOVER);
                }
                paint_icon(&pc, close.shrink(4.5), Icon::Close, HEADER_TEXT.c());
                close_clicked = c.clicked();
            }
            let text_right = if show_close {
                close.min.x - 3.0
            } else {
                rect.max.x - 6.0
            };
            let text_clip = Rect::from_min_max(
                pos2(rect.min.x + 8.0, rect.min.y),
                pos2(text_right, rect.max.y),
            )
            .intersect(clip);
            // The title of a file view is data: its name, "● " in front with unsaved changes.
            let color = if active { STRONG_TEXT } else { HEADER_TEXT };
            let title = fit_text(&tab.view.title(), text_clip.width(), |t| {
                ui.painter()
                    .layout_no_wrap_t(Text::data(t.to_owned()), font.clone(), color.c())
                    .size()
                    .x
            });
            p.with_clip_rect(text_clip).text_t(
                pos2(rect.min.x + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                Text::data(title),
                font.clone(),
                color.c(),
            );
            if close_clicked || resp.middle_clicked() {
                cmds.push(BarCmd::Close(tab.uid));
                continue;
            }
            if resp.secondary_clicked() {
                let at = resp.interact_pointer_pos().unwrap_or(rect.left_bottom());
                cmds.push(BarCmd::Menu(
                    tab.uid,
                    Rect::from_min_size(at, egui::Vec2::ZERO),
                ));
            } else if resp.clicked() && !active {
                cmds.push(BarCmd::Activate(i));
            }
            if resp.drag_started()
                && let Some(q) = resp.interact_pointer_pos()
            {
                cmds.push(BarCmd::Drag(tab.uid, q));
            }
        }
        cmds
    }

    fn apply(&mut self, host: &mut Host, ui: &egui::Ui, cmds: Vec<BarCmd>) {
        for c in cmds {
            match c {
                BarCmd::Activate(i) => self.activate(i),
                BarCmd::Close(uid) => self.request_close(host, uid),
                BarCmd::Menu(uid, at) => {
                    let rows = self.menu_rows(host, host.block, uid);
                    host.act(ViewAction::Menu { rows, at });
                }
                BarCmd::List(at) => {
                    let block = host.block;
                    let rows = self.list_rows(block);
                    host.act(ViewAction::Menu { rows, at });
                }
                BarCmd::Drag(uid, pos) => {
                    if self.tabs.len() > 1 {
                        let name = self.name_of(uid).unwrap_or_default();
                        host.app.start_file_tab_drag(host.block, uid, name, pos);
                    }
                }
            }
            ui.ctx().request_repaint();
        }
    }
}

/// Right edge of the area of the tabs: before the "all files" button when there is one.
fn clip_right(bar: Rect, list: bool) -> f32 {
    bar.max.x - PAD - if list { LIST_W } else { 0.0 }
}

/// What the view of a tab asked for, sorted ([`FileTabs::forward`]).
#[derive(Default)]
struct Translated {
    /// Views that replace the tab's view, in order (`Close` then `Open`: "Öffnen als Log").
    replace: Vec<Box<dyn BlockContent>>,
    /// Views to show in new tabs (`Open` without `Close`).
    add: Vec<Box<dyn BlockContent>>,
    /// Close the tab ([`ViewAction::CloseFileTab`]).
    close: bool,
    /// Everything else, for the app.
    rest: Vec<ViewAction>,
}

/// Sorts the actions queued by the view of a tab. A `Close` alone ("back" with nothing behind)
/// does nothing, as in a block of one file before tabs.
fn translate(queued: Vec<ViewAction>) -> Translated {
    let mut out = Translated::default();
    let mut leaving = false;
    for a in queued {
        match a {
            ViewAction::Close => leaving = true,
            ViewAction::Open(v) if leaving => {
                leaving = false;
                out.replace.push(v);
            }
            ViewAction::Open(v) => out.add.push(v),
            ViewAction::CloseFileTab => out.close = true,
            other => out.rest.push(other),
        }
    }
    out
}

/// Whether `a` and `b` name the same file: on a Windows machine without case and with either
/// separator (a stored path may have `/`, one from a directory block `\`).
fn same_path(windows: bool, a: &str, b: &str) -> bool {
    if windows {
        let key = |p: &str| p.replace('/', "\\").to_lowercase();
        key(a) == key(b)
    } else {
        a == b
    }
}

/// File and state of a tab's view as stored ([`BlockSpec::File`]; a log view as
/// [`FileView::Log`]).
fn tab_file(v: &dyn BlockContent) -> Option<OpenFile> {
    match v.spec()? {
        BlockSpec::File { file, .. } => Some(file),
        BlockSpec::Log {
            path,
            wrap,
            zoom_percent,
            ..
        } => {
            let mut f = OpenFile::new(path);
            f.view = FileView::Log;
            f.wrap = wrap;
            f.zoom_percent = zoom_percent;
            Some(f)
        }
        BlockSpec::Stream {
            title,
            command,
            connection,
            wrap,
            zoom_percent,
            live,
        } => {
            let mut f = OpenFile::stream(StreamTab {
                title,
                command,
                connection,
                live,
            });
            f.wrap = wrap;
            f.zoom_percent = zoom_percent;
            Some(f)
        }
        _ => None,
    }
}

impl BlockContent for FileTabs {
    fn chip(&self) -> Option<Chip> {
        self.shown().and_then(|v| v.chip())
    }

    fn kind_label(&self) -> Option<Text> {
        self.shown().and_then(|v| v.kind_label())
    }

    fn title(&self) -> String {
        self.shown().map(|v| v.title()).unwrap_or_default()
    }

    fn tooltip(&self) -> String {
        self.shown().map(|v| v.tooltip()).unwrap_or_default()
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        self.shown().map(|v| v.menu(block)).unwrap_or_default()
    }

    fn menu_item(&mut self, host: &mut Host, item: u32) {
        self.on_active(host, |v, h| v.menu_item(h, item));
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        let mut geom = *g;
        let mut cmds = Vec::new();
        if self.tabs.len() > 1 && g.body.height() > BAR_H * 2.0 {
            let bar = Rect::from_min_max(g.body.min, pos2(g.body.max.x, g.body.min.y + BAR_H));
            cmds = self.paint_bar(host, ui, bar, g.id);
            geom.body.min.y = bar.max.y;
        }
        let uid = self.tabs.get(self.active).map(|t| t.uid);
        if uid != self.painted {
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.view.shown_again();
            }
            self.painted = uid;
        }
        let painted = self.on_active(host, |v, h| v.paint(h, ui, &geom, active, now));
        if let Some(ask) = self.ask_close {
            // Another tab was chosen meanwhile: the question is gone.
            if self.tabs.get(self.active).map(|t| t.uid) == Some(ask) {
                self.paint_close_ask(host, ui, geom.body, g.id);
            } else {
                self.ask_close = None;
            }
        }
        self.apply(host, ui, cmds);
        painted
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        if self.ask_close.is_some() {
            // The question has the keyboard: Enter closes, Escape keeps the tab.
            if let Some(close) = close_key(k.key, k.mods.is_none()) {
                self.answer_close(host, close);
            }
            return true;
        }
        self.on_active(host, |v, h| v.key(h, k))
    }

    fn text(&mut self, host: &mut Host, text: &str) {
        if self.ask_close.is_some() {
            return;
        }
        self.on_active(host, |v, h| v.text(h, text));
    }

    fn spec(&self) -> Option<BlockSpec> {
        let files: Vec<OpenFile> = self
            .tabs
            .iter()
            .filter_map(|t| tab_file(t.view.as_ref()))
            .collect();
        if files.len() != self.tabs.len() {
            // A view without a file (cannot happen): store what the shown view says.
            return self.shown().and_then(|v| v.spec());
        }
        BlockSpec::file_block(files, self.active, self.src.source().clone())
    }

    fn can_back(&self) -> bool {
        self.shown().is_some_and(|v| v.can_back())
    }

    fn back_leaves(&self) -> bool {
        self.shown().is_none_or(|v| v.back_leaves())
    }

    fn mouse_back(&self) -> bool {
        self.shown().is_some_and(|v| v.mouse_back())
    }

    fn back(&mut self, host: &mut Host) {
        self.on_active(host, |v, h| v.back(h));
    }

    fn close(&mut self, host: &mut Host) {
        for t in &mut self.tabs {
            t.view.close(host);
        }
    }

    fn header_toggle(&self) -> Option<HeaderToggle> {
        self.shown().and_then(|v| v.header_toggle())
    }

    fn unsaved(&self) -> Option<String> {
        let all = self.unsaved_all();
        (!all.is_empty()).then(|| all.join(", "))
    }

    fn unsaved_all(&self) -> Vec<String> {
        self.tabs.iter().filter_map(|t| t.view.unsaved()).collect()
    }

    fn save_unsaved(&mut self, host: &mut Host) {
        let mut i = 0;
        while i < self.tabs.len() {
            let n = self.tabs.len();
            self.forward(host, i, |v, h| v.save_unsaved(h));
            if self.tabs.len() == n {
                i += 1;
            }
        }
    }

    fn saving(&self) -> bool {
        self.tabs.iter().any(|t| t.view.saving())
    }

    fn poll_saving(&mut self, host: &mut Host) {
        // A finished save may close its tab ("Speichern" in the question before closing): the
        // list can shrink meanwhile.
        let mut i = 0;
        while i < self.tabs.len() {
            let n = self.tabs.len();
            self.forward(host, i, |v, h| v.poll_saving(h));
            if self.tabs.len() == n {
                i += 1;
            }
        }
    }

    fn zoom_percent(&self) -> Option<u16> {
        self.shown().and_then(|v| v.zoom_percent())
    }

    fn set_zoom(&mut self, old: u16, new: u16) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.view.set_zoom(old, new);
        }
    }

    fn rescale(&mut self, ratio: f32) {
        for t in &mut self.tabs {
            t.view.rescale(ratio);
        }
    }

    fn file_drop(&self, pos: Pos2) -> Option<crate::dnd::FileDrop> {
        self.shown().and_then(|v| v.file_drop(pos))
    }

    fn running_command(&self) -> Option<Vec<String>> {
        // The shown tab first, then the others: a stream running in a tab behind asks too.
        self.shown()
            .and_then(|v| v.running_command())
            .or_else(|| self.tabs.iter().find_map(|t| t.view.running_command()))
    }

    fn remote_name(&self) -> Option<String> {
        self.shown().and_then(|v| v.remote_name())
    }

    fn file_tabs(&self) -> Option<&FileTabs> {
        Some(self)
    }

    fn file_tabs_mut(&mut self) -> Option<&mut FileTabs> {
        Some(self)
    }
}

/// A view stack for a block made of moved file views (the views keep their state).
pub(crate) fn stack_of(src: Arc<SourceHandle>, views: Vec<Box<dyn BlockContent>>) -> ViewStack {
    let remote = src.link().is_some().then(|| src.clone());
    let mut stack = ViewStack::new(Box::new(FileTabs::new(src, views, 0)));
    if let Some(r) = remote {
        stack.set_remote(r, false);
    }
    stack
}

#[cfg(test)]
mod tests;
