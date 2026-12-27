//! Block views that are not terminals: the common interface every such block kind
//! implements, and the stack of views of one block.
//!
//! # The interface
//!
//! A block whose [`BlockSpec`] is not a terminal gets a [`ViewStack`] instead of a
//! [`BlockView`](crate::block::BlockView) (`TangramApp::views`, keyed by block id; created in
//! `spawn_block_with` through
//! [`TangramApp::create_view`](crate::app::TangramApp::create_view)). Its views implement
//! [`BlockContent`]:
//!
//! - **Header**: [`BlockContent::title`], [`BlockContent::tooltip`] and the kind chip
//!   ([`BlockContent::chip`]) are shown in the block title like the chips of terminals.
//! - **Block menu**: [`BlockContent::menu`] lists own entries for the menu behind the "…"
//!   button of the block title; a chosen entry comes back as [`BlockContent::menu_item`].
//!   Context menus use the same window menu ([`ViewAction::Menu`]).
//! - **Drawing and mouse**: [`BlockContent::paint`] draws the body and handles the mouse
//!   (egui interactions inside the body).
//! - **Keyboard** when the block has the focus: [`BlockContent::key`] (returns whether the key
//!   was used; unused keys with Ctrl/Alt run the app shortcuts) and [`BlockContent::text`].
//! - **Restoring**: [`BlockContent::spec`] of the bottom view of the stack is written into the
//!   session after every call, so the state file always has the current state. A view above
//!   the bottom one whose spec can carry the bottom view (`BlockSpec::Log { below }`)
//!   is stored instead, with the bottom view's spec inside ([`ViewStack::spec`]).
//! - **Closing**: [`BlockContent::close`] when the view leaves the stack or the block closes.
//! - **Files**: a file view reports [`BlockSpec::File`] as its spec; on top of a
//!   directory the stack stores it with the directory in `below` (like the log). Unsaved
//!   changes ([`BlockContent::unsaved`]) make closing the block, tab, window or program ask
//!   ("Speichern" runs [`BlockContent::save_unsaved`] and waits for
//!   [`BlockContent::saving`]). A view may have its own zoom ([`BlockContent::zoom_percent`],
//!   [`BlockContent::set_zoom`]; Ctrl+wheel and `block:zoom-*` go there) and a switch in the
//!   block title ([`BlockContent::header_toggle`]).
//!
//! Views never block: file access goes through `tangram_fs::FsWorker`, the results are
//! picked up while painting. Everything that changes the layout or other blocks is queued as a
//! [`ViewAction`] and run by the app at the end of the window's frame. What a view reads or
//! does in the app right away (configuration, waker, clipboard, transfers, drags, RDP session,
//! window state) goes through the small methods of [`Host`]; the app itself is private to
//! `view::host`.
//!
//! # The view stack
//!
//! Opening a file in a directory block shows the file in the same block: the file view is
//! pushed onto the stack ([`ViewAction::Open`]). "Back" (header button, Alt+←) first goes back
//! inside the top view (e.g. the folder history, [`BlockContent::can_back`]), then pops the top
//! view ([`ViewAction::Close`]); the bottom view stays until the block closes.
//!
//! Detaching, drag & drop, magnifying and closing work on block ids and therefore need nothing
//! from the views.

pub(crate) mod conn;
pub(crate) mod dir;
pub(crate) mod fileinfo;
pub(crate) mod files;
mod host;
pub(crate) use host::Host;
pub(crate) mod lineedit;
pub(crate) mod log;
pub(crate) mod netask;
pub(crate) mod rdp;
pub(crate) mod remote;
pub(crate) mod remote_app;
mod remote_ui;
mod run_as_app;
pub(crate) mod scrollbar;
pub(crate) use run_as_app::RunAsAct;
pub(crate) mod colresize;
pub(crate) mod source;
pub(crate) mod status;
pub(crate) mod sys;
pub(crate) mod ui;
mod unavailable;
pub(crate) mod zscale;

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Rect};
use tangram_i18n::Text;
use tangram_layout::{BlockId, BlockSpec};

use crate::menu::MenuRow;
use crate::render::Metrics;
use crate::style::Tone;
use crate::tiles::BlockGeom;

/// The kind chip in the block title.
#[derive(Debug, Clone)]
pub(crate) struct Chip {
    pub label: Text,
    pub tone: Tone,
    /// Tooltip of the chip.
    pub tip: Option<Text>,
}

/// Header data of a view block (see `Host::view_header`).
pub(crate) struct HeaderInfo {
    pub title: String,
    pub tooltip: String,
    /// A status chip of the view.
    pub chip: Option<Chip>,
    /// "Back" in the title does something.
    pub can_back: bool,
    /// Kind and connection name (SSH) of the location chip; `None`: no place.
    pub location: Option<(crate::block::BlockKind, Option<String>)>,
    /// What the view shows, for the question when closing.
    pub kind_label: Option<Text>,
}

/// A key press for the view with the keyboard focus, with what the app shortcuts need.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyPress {
    pub key: egui::Key,
    pub physical: Option<egui::Key>,
    pub mods: egui::Modifiers,
    /// Block area of the window, metrics and scale (for shortcuts that open blocks).
    pub area: Rect,
    pub m: Metrics,
    pub ppp: f32,
    pub now: Instant,
}

/// Something a view wants the app to do; run at the end of the window's frame.
pub(crate) enum ViewAction {
    /// Show this view on top of the current one (same block).
    Open(Box<dyn BlockContent>),
    /// Remove the top view (back to the one below; never the bottom view).
    Close,
    /// Close the whole block ("Abbrechen" of the network question).
    CloseBlock,
    /// Make the views of the block again from its spec ("Öffnen" of the network question).
    Recreate,
    /// Close this tab of a file block (after the question about unsaved changes). Taken by
    /// the tabs of the block (`files::tabs`); elsewhere it does nothing.
    CloseFileTab,
    /// A button of a block as another user (password, cancel, su, ...).
    RunAs(run_as_app::RunAsAct),
    /// "In neuem Block bearbeiten" / "ansehen", "Öffnen" with `window.files_in_new_block`: these
    /// files (on `source`) as tabs of a file block of that connection, or in a new file block
    /// (`editblock.rs`).
    OpenInFileBlock {
        files: Vec<tangram_layout::OpenFile>,
        source: tangram_layout::Source,
    },
    /// A new local terminal block with this working directory, next to the block.
    NewTerminal { cwd: String },
    /// Open the window menu with these rows below `at` (context menu). The rows' commands
    /// are usually [`MenuCmd::View`](crate::menu::MenuCmd::View) of this block.
    Menu { rows: Vec<MenuRow>, at: Rect },
}

/// A switch in the block title (e.g. "Bearbeiten" of the Markdown preview); a click
/// runs [`BlockContent::menu_item`] with `item`.
#[derive(Debug, Clone)]
pub(crate) struct HeaderToggle {
    pub on: bool,
    pub tip: Text,
    pub item: u32,
}

/// What drawing a view produced.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Painted {
    /// Paint again after this time (loading, blinking caret, durations).
    pub wait: Option<Duration>,
}

/// A view of a block that is not a terminal (see the module docs).
pub(crate) trait BlockContent {
    /// A status chip in the block title (`None`: no chip). The place of the block is not
    /// part of it: that chip comes from [`Self::shows_location`].
    fn chip(&self) -> Option<Chip> {
        None
    }
    /// Whether the block has a place (local, SSH) and shows it as a chip in the title, like a
    /// terminal block. Views that belong to no place (RDP, connections, unavailable) say no.
    fn shows_location(&self) -> bool {
        true
    }
    /// The SSH connection the view shows data of although the block has no remote source (the
    /// output of `tt view` in a remote shell); `None`: the block's own place.
    fn remote_name(&self) -> Option<String> {
        None
    }
    /// A command still runs for this view (the output of `tt view`): closing asks first, like a
    /// terminal with a running program. `Some(names)`: the programs to name (empty: "a command").
    fn running_command(&self) -> Option<Vec<String>> {
        None
    }
    /// Name of what the view shows, for the question when closing (`None`: from the block's spec).
    fn kind_label(&self) -> Option<Text> {
        None
    }
    /// The view is the network question (`netask.rs`), for the tests of the app (Windows paths).
    #[cfg(all(test, windows))]
    fn is_net_question(&self) -> bool {
        false
    }
    /// Title in the block header (e.g. the folder name).
    fn title(&self) -> String;
    /// Tooltip of the title (e.g. the full path).
    fn tooltip(&self) -> String;
    /// Own entries of the block menu ("…" in the title). `block` goes into the commands.
    fn menu(&self, _block: BlockId) -> Vec<MenuRow> {
        Vec::new()
    }
    /// An entry of [`menu`](Self::menu) or of a context menu was chosen.
    fn menu_item(&mut self, _host: &mut Host, _item: u32) {}
    /// Draws the body `g.body` and handles the mouse. `active`: the block has the keyboard.
    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted;
    /// A key while the block has the focus; returns whether the view used it.
    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool;
    /// Typed text while the block has the focus.
    fn text(&mut self, host: &mut Host, text: &str);
    /// State for restoring (only asked of the bottom view of the stack).
    fn spec(&self) -> Option<BlockSpec> {
        None
    }
    /// Whether "back" has something to do inside this view.
    fn can_back(&self) -> bool {
        false
    }
    /// "Back" would only leave this view (to the one below). For the bottom view of a block
    /// (e.g. a file opened with `tangram view`) there is nothing to go back to.
    fn back_leaves(&self) -> bool {
        false
    }
    /// Whether the "back" side button of the mouse over the block does what the back button in
    /// the title does (file views; the folder view steps through its own history instead).
    fn mouse_back(&self) -> bool {
        false
    }
    /// One step back inside this view.
    fn back(&mut self, _host: &mut Host) {}
    /// The view leaves the block (popped or block closed): stop watching, drop state.
    fn close(&mut self, _host: &mut Host) {}
    /// A switch in the block title.
    fn header_toggle(&self) -> Option<HeaderToggle> {
        None
    }
    /// Name of the document with unsaved changes (closing and quitting ask first).
    fn unsaved(&self) -> Option<String> {
        None
    }
    /// "Speichern" in the close question: start saving the unsaved changes.
    fn save_unsaved(&mut self, _host: &mut Host) {}
    /// A save is running.
    fn saving(&self) -> bool {
        false
    }
    /// Picks up finished saves while the block is not drawn (hidden tab), for closing.
    fn poll_saving(&mut self, _host: &mut Host) {}
    /// Own zoom of the view in percent (block title, font size); `None`: none.
    fn zoom_percent(&self) -> Option<u16> {
        None
    }
    /// Block zoom from `old` to `new` percent (Ctrl+wheel, `block:zoom-*`).
    fn set_zoom(&mut self, _old: u16, _new: u16) {}
    /// The global zoom changed by `ratio` (new / old): views that scroll in points keep the
    /// same rows in view.
    fn rescale(&mut self, _ratio: f32) {}
    /// Where entries dragged from a directory block go when dropped at `pos` (window points, last frame's layout).
    /// `None`: they cannot be dropped here.
    fn file_drop(&self, _pos: egui::Pos2) -> Option<crate::dnd::FileDrop> {
        None
    }
    /// Names of all documents with unsaved changes (a view with inner tabs has several).
    fn unsaved_all(&self) -> Vec<String> {
        self.unsaved().into_iter().collect()
    }
    /// The view is a tab of a file block and is to be closed: asks first if it has unsaved
    /// changes, then queues [`ViewAction::CloseFileTab`].
    fn close_tab(&mut self, host: &mut Host) {
        host.act(ViewAction::CloseFileTab);
    }
    /// The view is shown (again) after another view was shown in its place (a tab of a file
    /// block): it takes the keyboard anew if the block has it.
    fn shown_again(&mut self) {}
    /// The inner tabs of a file block of its own (`files::tabs`); `None` for all other views.
    fn file_tabs(&self) -> Option<&files::tabs::FileTabs> {
        None
    }
    fn file_tabs_mut(&mut self) -> Option<&mut files::tabs::FileTabs> {
        None
    }
}

/// The views of one block: the bottom view and the ones opened on top of it.
pub(crate) struct ViewStack {
    root: Box<dyn BlockContent>,
    above: Vec<Box<dyn BlockContent>>,
    /// A remote block: its source and the helper generation the views were made
    /// with (a new one means reconnected: the views load again).
    remote: Option<(Arc<source::SourceHandle>, u64)>,
    /// The views wait for the helper (a placeholder shows the state, no strip over it).
    waiting: bool,
}

impl ViewStack {
    pub fn new(root: Box<dyn BlockContent>) -> Self {
        Self {
            root,
            above: Vec::new(),
            remote: None,
            waiting: false,
        }
    }

    /// Marks the stack as showing remote `src` as of its current helper generation;
    /// `waiting`: its views are a placeholder until the helper is ready.
    pub fn set_remote(&mut self, src: Arc<source::SourceHandle>, waiting: bool) {
        let g = src.generation();
        self.remote = Some((src, g));
        self.waiting = waiting;
    }

    /// Where the block works, for the location chip: SSH with the connection name for a remote
    /// block, otherwise this machine; `None` if the top view has no place (RDP, connections, ...).
    pub fn location(&self) -> Option<(crate::block::BlockKind, Option<String>)> {
        use crate::block::BlockKind;
        let top = self.top();
        top.shows_location()
            .then(|| match (self.remote(), top.remote_name()) {
                (Some(s), _) => (BlockKind::Ssh, s.host().map(str::to_owned)),
                (None, Some(name)) => (BlockKind::Ssh, Some(name)),
                (None, None) => (BlockKind::Local, None),
            })
    }

    /// The views are a placeholder waiting for the helper.
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// The remote source of the block, if any.
    pub fn remote(&self) -> Option<&Arc<source::SourceHandle>> {
        self.remote.as_ref().map(|(s, _)| s)
    }

    /// Whether the helper connected again since the views were made.
    pub fn reconnected(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|(s, g)| s.generation() != *g && s.state() == remote::LinkState::Ready)
    }

    /// The views stay as they are after a reconnect (unsaved changes).
    pub fn keep_after_reconnect(&mut self) {
        if let Some((s, g)) = &mut self.remote {
            *g = s.generation();
        }
    }

    pub fn depth(&self) -> usize {
        1 + self.above.len()
    }

    pub fn top(&self) -> &dyn BlockContent {
        self.above.last().unwrap_or(&self.root).as_ref()
    }

    pub fn top_mut(&mut self) -> &mut dyn BlockContent {
        self.above.last_mut().unwrap_or(&mut self.root).as_mut()
    }

    pub fn root(&self) -> &dyn BlockContent {
        self.root.as_ref()
    }

    /// The inner tabs of a file block of its own (nothing on top of them).
    pub fn file_tabs(&self) -> Option<&files::tabs::FileTabs> {
        self.above
            .is_empty()
            .then(|| self.root.file_tabs())
            .flatten()
    }

    pub fn file_tabs_mut(&mut self) -> Option<&mut files::tabs::FileTabs> {
        if !self.above.is_empty() {
            return None;
        }
        self.root.file_tabs_mut()
    }

    pub fn push(&mut self, v: Box<dyn BlockContent>) {
        self.above.push(v);
    }

    /// Removes the top view unless it is the bottom one.
    pub fn pop(&mut self) -> Option<Box<dyn BlockContent>> {
        self.above.pop()
    }

    /// The state to store for the block: the bottom view's spec, or the top view's spec with
    /// the bottom one inside if the top view's kind can carry it (a log opened from a
    /// directory).
    pub fn spec(&self) -> Option<BlockSpec> {
        let root = self.root().spec();
        match self.above.last().and_then(|t| t.spec()) {
            Some(BlockSpec::Log {
                path,
                follow,
                wrap,
                filter,
                source,
                zoom_percent,
                ..
            }) => Some(BlockSpec::Log {
                path,
                follow,
                wrap,
                filter,
                source,
                below: root.map(Box::new),
                zoom_percent,
            }),
            Some(BlockSpec::File { file, source, .. }) => Some(BlockSpec::File {
                file,
                source,
                below: root.map(Box::new),
                tabs: Vec::new(),
                active: 0,
            }),
            _ => root,
        }
    }

    /// Whether "back" does something: inside the top view, or popping it.
    pub fn can_back(&self) -> bool {
        if self.above.is_empty() && self.root.back_leaves() {
            return false;
        }
        self.top().can_back() || !self.above.is_empty()
    }

    /// All views, bottom first.
    pub fn views(&self) -> impl Iterator<Item = &dyn BlockContent> {
        std::iter::once(self.root.as_ref()).chain(self.above.iter().map(|v| v.as_ref()))
    }

    /// All views, bottom first (mutable).
    pub fn views_mut(&mut self) -> impl Iterator<Item = &mut Box<dyn BlockContent>> {
        std::iter::once(&mut self.root).chain(self.above.iter_mut())
    }

    /// The global zoom changed by `ratio` (see [`BlockContent::rescale`]).
    pub fn rescale(&mut self, ratio: f32) {
        for v in self.views_mut() {
            v.rescale(ratio);
        }
    }

    /// All views, top first (for closing).
    pub fn into_views(self) -> Vec<Box<dyn BlockContent>> {
        let mut v = self.above;
        v.reverse();
        v.push(self.root);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        name: &'static str,
        back: bool,
        spec: Option<BlockSpec>,
    }

    impl BlockContent for Fake {
        fn chip(&self) -> Option<Chip> {
            None
        }
        fn title(&self) -> String {
            self.name.to_owned()
        }
        fn tooltip(&self) -> String {
            String::new()
        }
        fn paint(
            &mut self,
            _: &mut Host,
            _: &egui::Ui,
            _: &BlockGeom,
            _: bool,
            _: Instant,
        ) -> Painted {
            Painted::default()
        }
        fn key(&mut self, _: &mut Host, _: &KeyPress) -> bool {
            false
        }
        fn text(&mut self, _: &mut Host, _: &str) {}
        fn can_back(&self) -> bool {
            self.back
        }
        fn spec(&self) -> Option<BlockSpec> {
            self.spec.clone()
        }
        fn remote_name(&self) -> Option<String> {
            self.name.strip_prefix("output on ").map(str::to_owned)
        }
    }

    fn fake(name: &'static str, back: bool) -> Box<dyn BlockContent> {
        Box::new(Fake {
            name,
            back,
            spec: None,
        })
    }

    #[test]
    fn a_log_on_top_carries_the_view_below() {
        let dir = BlockSpec::directory("/var/log");
        let mut s = ViewStack::new(Box::new(Fake {
            name: "dir",
            back: false,
            spec: Some(dir.clone()),
        }));
        assert_eq!(s.spec(), Some(dir.clone()));
        // A view without own state above: the directory is stored.
        s.push(fake("info", false));
        assert_eq!(s.spec(), Some(dir.clone()));
        s.pop();
        s.push(Box::new(Fake {
            name: "log",
            back: false,
            spec: Some(BlockSpec::log("/var/log/a.log")),
        }));
        match s.spec() {
            Some(BlockSpec::Log { path, below, .. }) => {
                assert_eq!(path, "/var/log/a.log");
                assert_eq!(below.as_deref(), Some(&dir));
            }
            other => panic!("{other:?}"),
        }
        // A file view keeps the directory below as well.
        s.pop();
        s.push(Box::new(Fake {
            name: "file",
            back: false,
            // The top view's source is kept.
            spec: Some(BlockSpec::File {
                file: tangram_layout::OpenFile::new("/t/a.md"),
                source: tangram_layout::Source::unavailable(),
                below: None,
                tabs: Vec::new(),
                active: 0,
            }),
        }));
        match s.spec() {
            Some(BlockSpec::File {
                file,
                source,
                below,
                ..
            }) => {
                assert_eq!(source, tangram_layout::Source::unavailable());
                assert_eq!(file.path, "/t/a.md");
                assert_eq!(below.as_deref(), Some(&dir));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn stack_keeps_its_bottom_view() {
        let mut s = ViewStack::new(fake("dir", false));
        assert_eq!(s.depth(), 1);
        assert!(!s.can_back());
        assert!(s.pop().is_none());
        s.push(fake("file", false));
        assert_eq!(s.top().title(), "file");
        assert_eq!(s.root().title(), "dir");
        assert!(s.can_back(), "popping the file view goes back");
        assert_eq!(s.pop().map(|v| v.title()).as_deref(), Some("file"));
        assert_eq!(s.top().title(), "dir");
    }

    /// A file view: "back" goes to its previous file or leaves it.
    struct FileLike {
        history: usize,
    }

    impl BlockContent for FileLike {
        fn chip(&self) -> Option<Chip> {
            None
        }
        fn title(&self) -> String {
            "file".into()
        }
        fn tooltip(&self) -> String {
            String::new()
        }
        fn paint(
            &mut self,
            _: &mut Host,
            _: &egui::Ui,
            _: &BlockGeom,
            _: bool,
            _: Instant,
        ) -> Painted {
            Painted::default()
        }
        fn key(&mut self, _: &mut Host, _: &KeyPress) -> bool {
            false
        }
        fn text(&mut self, _: &mut Host, _: &str) {}
        fn can_back(&self) -> bool {
            true
        }
        fn back_leaves(&self) -> bool {
            self.history == 0
        }
    }

    #[test]
    fn output_of_a_remote_shell_shows_its_connection() {
        let s = ViewStack::new(fake("output on web", false));
        assert!(s.remote().is_none());
        assert_eq!(
            s.location(),
            Some((crate::block::BlockKind::Ssh, Some("web".to_owned())))
        );
    }

    #[test]
    fn a_remote_stack_notices_a_reconnect() {
        use remote::{HelperLink, LinkState, tests::poll_until};
        let (src, link) = remote::tests::remote_handle();
        let mut s = ViewStack::new(fake("dir", false));
        assert!(s.remote().is_none() && !s.reconnected());
        assert_eq!(s.location(), Some((crate::block::BlockKind::Local, None)));
        s.set_remote(src.clone(), false);
        assert!(!s.waiting());
        assert_eq!(s.remote().and_then(|r| r.host()), Some("web"));
        assert_eq!(
            s.location(),
            Some((crate::block::BlockKind::Ssh, Some("web".to_owned())))
        );
        assert!(!s.reconnected(), "made with the current connection");
        link.kill();
        poll_until(&*link, |st| *st == LinkState::Ready);
        assert_eq!(link.generation(), 2);
        assert!(s.reconnected(), "the views load again");
        // Unsaved changes: the views stay, and are not asked again for this connection.
        s.keep_after_reconnect();
        assert!(!s.reconnected());
        // A placeholder waiting for the helper is made again once it is ready.
        let mut w = ViewStack::new(fake("wait", false));
        w.set_remote(src, true);
        assert!(w.waiting() && !w.reconnected());
    }

    #[test]
    fn a_file_block_of_its_own_has_no_back() {
        // Opened by `tangram view`: the file is the bottom view.
        let s = ViewStack::new(Box::new(FileLike { history: 0 }));
        assert!(!s.can_back());
        // With a previous file (a link was followed) it goes back to that.
        let s = ViewStack::new(Box::new(FileLike { history: 1 }));
        assert!(s.can_back());
        // On top of a directory it leaves to the directory (with the question if unsaved).
        let mut s = ViewStack::new(fake("dir", false));
        s.push(Box::new(FileLike { history: 0 }));
        assert!(s.can_back());
        assert!(s.top().can_back(), "the file view asks before leaving");
    }

    #[test]
    fn back_inside_the_top_view_counts() {
        let mut s = ViewStack::new(fake("dir", true));
        assert!(s.can_back());
        s.push(fake("file", false));
        let order: Vec<String> = s.into_views().iter().map(|v| v.title()).collect();
        assert_eq!(order, ["file", "dir"], "closing goes top first");
    }
}
