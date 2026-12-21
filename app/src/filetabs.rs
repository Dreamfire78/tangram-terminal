//! File tabs across blocks: opening a file as a tab of a file block, and moving a tab
//! into its own block or into another file block of the same connection – by its context menu or
//! by dragging it (`dnd.rs`, [`crate::dnd::DragKind::FileTab`]).
//!
//! A moved tab keeps its view as it is (unsaved changes, cursor, undo history): the view is taken
//! out of one block's [`FileTabs`] and put into the other's, never made again from the spec.
//! Moving needs the same source on both sides (the same SSH connection and the same user), so
//! that a file is never saved through another connection or as another user than the block shows.

use eframe::egui::Rect;
use tangram_layout::{BlockId, BlockSpec, Direction, FileView, OpenFile, Source, TabId};

use crate::app::{GAP, TangramApp, to_layout};
use crate::view::files::tabs::{FileTabs, stack_of};

/// An entry of the context menu of a file tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileTabOp {
    Close,
    CloseOthers,
    /// "In eigenen Block verschieben": a new block right of this one.
    ToNewBlock,
    /// "Verschieben nach ▸ …": into the tabs of that file block.
    MoveTo(BlockId),
    /// An entry of the list of all files: shows that file.
    Show,
}

/// Where a moved file tab goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TabDest {
    /// Into the tabs of this file block.
    Into(BlockId),
    /// A new block on side `dir` of this block.
    Beside(BlockId, Direction),
    /// A new block docked to edge `dir` of the tab (its block area `area`, window points).
    TabEdge(TabId, Direction, Rect),
    /// A new block in this tab (laid out in `area`).
    IntoTab(TabId, Rect),
}

/// What a dragged file tab can do over a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabFit {
    /// Become a tab of this file block.
    Into,
    /// Nothing (a file block of another connection, or it has this file already).
    Refuse,
    /// A new block beside it (the edge zones of block drag & drop).
    Zones,
    /// The tab's own block: like [`TabFit::Zones`], but not over its title and tab bar (a drag
    /// released on its own bar stays a tab).
    Own,
}

/// Whether `block:close` closes only the shown tab of a block with `file_tabs` inner tabs
/// (`None`: no file block of its own): with two or more; the last one closes the block.
pub(crate) fn closes_only_the_tab(file_tabs: Option<usize>) -> bool {
    file_tabs.is_some_and(|n| n >= 2)
}

/// Whether a dragged tab from a block on `from` may join a block on `to`: the same source, and
/// one this version can provide.
pub(crate) fn same_source(from: &Source, to: &Source) -> bool {
    from == to && !matches!(from, Source::Unavailable(_))
}

impl TangramApp {
    /// The inner tabs of block `b`, if it is a file block of its own whose views are made.
    fn tabs_of(&self, b: BlockId) -> Option<&FileTabs> {
        self.blocks.view(&b)?.file_tabs()
    }

    /// The gap in the bar of `block` a tab was dragged over (see `FileTabs::drop_slot`), once.
    pub(crate) fn take_file_tab_drop_slot(&mut self, block: BlockId) -> Option<usize> {
        self.blocks
            .view_mut(&block)?
            .file_tabs_mut()
            .and_then(|ft| ft.take_drop_slot())
    }

    /// Moves tab `uid` of file block `block` to gap `slot` of its own tab bar (before tab `slot`;
    /// the number of tabs: at the end) and stores the new order. The shown tab stays shown.
    pub(crate) fn reorder_file_tab(&mut self, block: BlockId, uid: u64, slot: usize) -> bool {
        let moved = self
            .blocks
            .view_mut(&block)
            .and_then(|st| st.file_tabs_mut())
            .is_some_and(|ft| ft.reorder(uid, slot));
        if moved {
            self.sync_spec(block);
        }
        moved
    }

    /// Writes the state of the views of `id` into the session.
    fn sync_spec(&mut self, id: BlockId) {
        if let Some(spec) = self.blocks.view(&id).and_then(|st| st.spec())
            && let Some(s) = self.session.spec_mut(id)
            && *s != spec
        {
            *s = spec;
        }
    }

    /// Opens `file` as a tab of file block `block` and shows it there; a tab with the same file
    /// is only shown (no second one). The path is one on the block's source (its connection).
    /// Returns `false` if `block` is no file block of its own with its views made (a remote block
    /// waiting for its helper, a file opened in a directory block, another kind): the caller opens
    /// a block instead. Meant for "In neuem Block bearbeiten", `tt edit` and `tt view`.
    pub(crate) fn open_file_as_tab(&mut self, block: BlockId, file: OpenFile) -> bool {
        if self.tabs_of(block).is_none() {
            return false;
        }
        self.with_view(block, |st, h| st.file_tabs_mut().map(|ft| ft.open(h, file)))
            .flatten()
            .is_some()
    }

    /// Whether `block` is in a normal window (not a detached one: no room for a second block
    /// there), so that a tab of it can go into a block of its own.
    pub(crate) fn file_tab_room_beside(&self, block: BlockId) -> bool {
        self.session
            .locate_block(block)
            .and_then(|(w, _)| self.session.window(w))
            .is_some_and(|w| !w.is_detached())
    }

    /// The other file blocks in the window of `from` that a tab with file `path` on `source` can
    /// move into ("Verschieben nach ▸"), with their titles, in block order. Works while the views of
    /// `from` are taken out (its menu is built while it draws).
    pub(crate) fn file_tab_targets(
        &self,
        from: BlockId,
        source: &Source,
        path: &str,
    ) -> Vec<(BlockId, String)> {
        let Some((wid, _)) = self.session.locate_block(from) else {
            return Vec::new();
        };
        self.blocks
            .view_ids()
            .copied()
            .filter(|b| *b != from)
            .filter(|b| self.session.locate_block(*b).is_some_and(|(w, _)| w == wid))
            .filter(|b| self.tab_fit_at(source, path, *b) == TabFit::Into)
            .map(|b| (b, self.block_title(b)))
            .collect()
    }

    /// What tab `uid` of `from` dragged over block `b` can do there.
    pub(crate) fn file_tab_fit(&self, from: BlockId, uid: u64, b: BlockId) -> TabFit {
        if b == from {
            return TabFit::Own;
        }
        let Some(file) = self.tabs_of(from).and_then(|ft| {
            ft.file_of(uid)
                .map(|f| (ft.source().source().clone(), f.path))
        }) else {
            return TabFit::Refuse;
        };
        self.tab_fit_at(&file.0, &file.1, b)
    }

    /// What a tab with file `path` on `source` can do over block `b` (not its own).
    fn tab_fit_at(&self, source: &Source, path: &str, b: BlockId) -> TabFit {
        let Some(there) = self.tabs_of(b) else {
            // A file block whose views are not there yet (waiting for its helper) takes nothing.
            return match self.session.spec(b) {
                Some(BlockSpec::File { below: None, .. }) => TabFit::Refuse,
                _ => TabFit::Zones,
            };
        };
        if same_source(source, there.source().source()) && there.position_of_path(path).is_none() {
            TabFit::Into
        } else {
            TabFit::Refuse
        }
    }

    /// A chosen entry of the context menu of a file tab.
    pub(crate) fn run_file_tab_op(&mut self, block: BlockId, uid: u64, op: FileTabOp) {
        match op {
            FileTabOp::Close => {
                self.with_view(block, |st, h| {
                    if let Some(ft) = st.file_tabs_mut() {
                        ft.request_close(h, uid);
                    }
                });
            }
            FileTabOp::CloseOthers => {
                self.with_view(block, |st, h| {
                    if let Some(ft) = st.file_tabs_mut() {
                        ft.close_others(h, uid);
                    }
                });
            }
            FileTabOp::ToNewBlock => {
                // Beside the block, or below it when it is narrow (`opening::split_direction`).
                let dir = self
                    .win
                    .hit
                    .blocks
                    .iter()
                    .find(|(b, _)| *b == block)
                    .map_or(Direction::Right, |(_, r)| {
                        crate::opening::split_direction(to_layout(*r))
                    });
                self.move_file_tab(block, uid, TabDest::Beside(block, dir));
            }
            FileTabOp::Show => {
                self.with_view(block, |st, _| {
                    if let Some(ft) = st.file_tabs_mut() {
                        ft.show(uid);
                    }
                });
            }
            FileTabOp::MoveTo(to) => {
                self.move_file_tab(block, uid, TabDest::Into(to));
            }
        }
    }

    /// Moves tab `uid` of file block `from` to `dest` with its view as it is. The block that
    /// gets it is focused (its tab becomes active). `None`: not possible (the last tab, another
    /// connection, the file is open there already, no room); nothing changed then.
    pub(crate) fn move_file_tab(
        &mut self,
        from: BlockId,
        uid: u64,
        dest: TabDest,
    ) -> Option<BlockId> {
        let ft = self.tabs_of(from)?;
        if ft.len() < 2 {
            return None;
        }
        let file = ft.file_of(uid)?;
        let src = ft.source().clone();
        let source = src.source().clone();
        if matches!(source, Source::Unavailable(_)) {
            return None;
        }
        // The new block first: if there is no room, nothing is taken.
        let (target, created) = match dest {
            TabDest::Into(t) => {
                if self.file_tab_fit(from, uid, t) != TabFit::Into {
                    return None;
                }
                (t, false)
            }
            _ => {
                let spec = BlockSpec::file_block(vec![file], 0, source)?;
                let made = match dest {
                    TabDest::Beside(b, dir) => self.session.split_block(b, dir, spec),
                    TabDest::IntoTab(tab, area) => {
                        self.session
                            .add_block_balanced(tab, spec, to_layout(area), GAP)
                    }
                    TabDest::TabEdge(tab, dir, area) => {
                        let added =
                            self.session
                                .add_block_balanced(tab, spec, to_layout(area), GAP);
                        match added {
                            Ok(b) => match self.session.move_block_to_tab_edge(b, tab, dir) {
                                Ok(_) => Ok(b),
                                Err(e) => {
                                    // No block without a view is left behind.
                                    let _ = self.session.close_block(b);
                                    Err(e)
                                }
                            },
                            Err(e) => Err(e),
                        }
                    }
                    TabDest::Into(_) => return None,
                };
                (made.ok()?, true)
            }
        };
        let view = self
            .blocks
            .view_mut(&from)
            .and_then(|st| st.file_tabs_mut())
            .and_then(|ft| ft.take(uid));
        let Some(view) = view else {
            if created {
                let _ = self.session.close_block(target);
            }
            return None;
        };
        if created {
            self.blocks.take_term(&target);
            self.blocks.set_view(target, stack_of(src, vec![view]));
            self.reanchor_dialogs();
        } else if let Some(ft) = self
            .blocks
            .view_mut(&target)
            .and_then(|st| st.file_tabs_mut())
        {
            ft.insert(view);
        }
        self.sync_spec(from);
        self.sync_spec(target);
        if let Some((wid, tab)) = self.session.locate_block(target) {
            if let Some(w) = self.session.window_mut(wid) {
                let _ = w.activate(tab);
            }
            if let Some(t) = self.session.tab_mut(tab) {
                let _ = t.focus(target);
            }
        }
        Some(target)
    }

    /// Whether the whole file block `from` can dock as tabs into file block `to`: both are file
    /// blocks of their own with their views made, on the same source.
    pub(crate) fn can_dock_block(&self, from: BlockId, to: BlockId) -> bool {
        if from == to {
            return false;
        }
        match (self.tabs_of(from), self.tabs_of(to)) {
            (Some(a), Some(b)) => same_source(a.source().source(), b.source().source()),
            _ => false,
        }
    }

    /// The other file blocks in the window of file block `from` it can dock into as tabs ("Als
    /// Tab zu ▸"), with their titles, in block order.
    pub(crate) fn block_dock_targets(&self, from: BlockId) -> Vec<(BlockId, String)> {
        let Some((wid, _)) = self.session.locate_block(from) else {
            return Vec::new();
        };
        self.blocks
            .view_ids()
            .copied()
            .filter(|b| self.session.locate_block(*b).is_some_and(|(w, _)| w == wid))
            .filter(|b| self.can_dock_block(from, *b))
            .map(|b| (b, self.block_title(b)))
            .collect()
    }

    /// Docks the whole file block `from` into file block `into`: all its files become tabs
    /// there with their views as they are (unsaved changes, cursor, undo; see
    /// [`FileTabs::absorb`] for files open on both sides), the file shown in `from` is shown, and
    /// `from` goes away without a question (nothing of it is lost). `into` gets the focus.
    /// `false`: not possible, nothing changed.
    pub(crate) fn dock_file_block(&mut self, from: BlockId, into: BlockId) -> bool {
        if !self.can_dock_block(from, into) {
            return false;
        }
        let Some((views, active)) = self
            .blocks
            .view_mut(&from)
            .and_then(|st| st.file_tabs_mut())
            .map(|ft| ft.take_all())
        else {
            return false;
        };
        self.with_view(into, |st, h| {
            if let Some(ft) = st.file_tabs_mut() {
                for mut spare in ft.absorb(views, active) {
                    spare.close(h);
                }
            }
        });
        // Its views are gone: closing it closes nothing else.
        self.close_block_now(from);
        self.show_block(into);
        true
    }

    /// Whether files on `source` dragged out of a directory block open as tabs in block `b`: a
    /// file block of its own with its views made, on the same source.
    pub(crate) fn takes_files_as_tabs(&self, source: &Source, b: BlockId) -> bool {
        self.tabs_of(b)
            .is_some_and(|ft| same_source(source, ft.source().source()))
    }

    /// Opens `paths` (files on the block's source) as tabs of file block `block` in the editor
    /// view, like "In neuem Block bearbeiten"; a file open there already is only shown. The block
    /// gets the focus.
    pub(crate) fn open_files_as_tabs(&mut self, block: BlockId, paths: &[String]) {
        let mut shown = false;
        for p in paths {
            let mut f = OpenFile::new(p.clone());
            f.view = FileView::Editor;
            shown |= self.open_file_as_tab(block, f);
        }
        if shown {
            self.show_block(block);
        }
    }

    /// `block:file-tab-next` / `-prev` in file block `block`.
    pub(crate) fn file_tab_step(&mut self, block: BlockId, delta: isize) {
        self.with_view(block, |st, _| {
            if let Some(ft) = st.file_tabs_mut() {
                ft.step(delta);
            }
        });
    }

    /// `block:close` (Alt+W) on block `block`: in a file block with several tabs only the shown
    /// tab (like `block:file-tab-close`), else the block. The "×" of the header closes the block.
    pub(crate) fn close_block_by_key(&mut self, block: BlockId) {
        if closes_only_the_tab(self.tabs_of(block).map(FileTabs::len)) {
            self.file_tab_close_active(block);
        } else {
            self.close_block(block);
        }
    }

    /// The action whose keys close a file tab (for its tooltip and menu): "Datei-Tab schließen"
    /// if it has keys, else for the shown tab "Block schließen" (Alt+W closes only that tab).
    pub(crate) fn tab_close_action(&self, shown: bool) -> &'static str {
        const TAB: &str = "block:file-tab-close";
        if shown && self.config.keymap.bindings_for(TAB).is_empty() {
            "block:close"
        } else {
            TAB
        }
    }

    /// Whether block `block` is a file block with several tabs (Alt+W closes only one of them).
    pub(crate) fn has_several_file_tabs(&self, block: BlockId) -> bool {
        closes_only_the_tab(self.tabs_of(block).map(FileTabs::len))
    }

    /// `block:file-tab-close`: closes the shown tab of file block `block` (asking first if it has
    /// unsaved changes); the last one closes the block with its question.
    pub(crate) fn file_tab_close_active(&mut self, block: BlockId) {
        self.with_view(block, |st, h| {
            if let Some(ft) = st.file_tabs_mut()
                && let Some(uid) = ft.uids().get(ft.active()).copied()
            {
                ft.request_close(h, uid);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::{RunAs, Via};

    #[test]
    fn alt_w_closes_one_of_several_file_tabs_else_the_block() {
        assert!(closes_only_the_tab(Some(3)));
        assert!(closes_only_the_tab(Some(2)));
        // The last tab: the block (with its question).
        assert!(!closes_only_the_tab(Some(1)));
        // Not a file block of its own (terminal, directory, a file over a directory).
        assert!(!closes_only_the_tab(None));
    }

    #[test]
    fn tabs_join_only_the_same_connection_and_user() {
        assert!(same_source(&Source::Local, &Source::Local));
        assert!(same_source(&Source::remote("web"), &Source::remote("web")));
        assert!(!same_source(&Source::remote("web"), &Source::remote("db")));
        assert!(!same_source(&Source::Local, &Source::remote("web")));
        // Another user on the same machine is another place to save to.
        let root = Source::remote("web").with_run_as(Some(RunAs::new("root", Via::Sudo)));
        assert!(!same_source(&Source::remote("web"), &root));
        assert!(same_source(&root, &root.clone()));
        // What this version cannot provide never takes tabs.
        assert!(!same_source(&Source::unavailable(), &Source::unavailable()));
    }
}
