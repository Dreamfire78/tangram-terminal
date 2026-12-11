//! "In neuem Block bearbeiten/ansehen", files opened in a directory block
//! (`window.files_in_new_block`), `tt edit` / `tt view` (also output streams) and `tangram view`:
//! the file goes as a tab into a file block of the same connection if the main window has one
//! (several: the one focused last), otherwise into a new file block next to the active block
//! (`open_beside`).
//!
//! The main window here is the one a new block would open in ([`crate::opening::target`]: for a
//! detached block's window the tab it came from), together with the detached blocks that belong
//! to it. A file that is open in that block already only gets its tab shown
//! ([`TangramApp::open_file_as_tab`]); afterwards the block is focused and its tab or window comes
//! to the front.

use eframe::egui::Rect;
use tangram_layout::{BlockId, BlockSpec, FileView, OpenFile, Source, WindowId};

use crate::app::TangramApp;
use crate::filetabs::same_source;
use crate::render::Metrics;

/// The file and its connection if `spec` is a file block of its own with one file (a file or a
/// log, as `tt` and `tangram view` open them, or an output stream); `None` for everything else (directories, a file
/// over a directory, several tabs).
pub(crate) fn single_file(spec: &BlockSpec) -> Option<(OpenFile, Source)> {
    match spec {
        BlockSpec::File {
            file,
            source,
            below: None,
            tabs,
            ..
        } if tabs.is_empty() => Some((file.clone(), source.clone())),
        BlockSpec::Log {
            path,
            source,
            below: None,
            ..
        } => {
            let mut file = OpenFile::new(path.clone());
            file.view = FileView::Log;
            Some((file, source.clone()))
        }
        _ => None,
    }
}

/// The block of `candidates` that was focused last: higher rank = later; blocks never focused
/// (rank 0) come last, in the given order.
pub(crate) fn most_recent(
    candidates: &[BlockId],
    rank: &dyn Fn(BlockId) -> u64,
) -> Option<BlockId> {
    let mut best: Option<(u64, BlockId)> = None;
    for b in candidates {
        let r = rank(*b);
        if best.is_none_or(|(br, _)| r > br) {
            best = Some((r, *b));
        }
    }
    best.map(|(_, b)| b)
}

impl TangramApp {
    /// Remembers the focused block of this window as the one focused last (called every frame of
    /// a focused window; cheap when nothing changed).
    pub(crate) fn note_focus(&mut self) {
        let Some(b) = self.focused() else { return };
        if self.focus_ranks.get(&b) == Some(&self.focus_seq) {
            return;
        }
        self.focus_seq += 1;
        self.focus_ranks.insert(b, self.focus_seq);
    }

    /// Opens `spec`: a file as a tab of a file block (see the module docs), anything else
    /// beside the active block as usual.
    pub(crate) fn open_routed(&mut self, spec: BlockSpec, area: Rect, m: &Metrics, ppp: f32) {
        match single_file(&spec) {
            Some((file, source)) => {
                self.open_files_routed(vec![file], source, Some(spec), area, m, ppp);
            }
            None => {
                self.open_beside(spec, area, m, ppp);
            }
        }
    }

    /// Opens `files` (on `source`) as tabs of the file block of that connection that was focused
    /// last in the main window; without one, `fallback` (or a new file block with all of them)
    /// opens beside the active block.
    pub(crate) fn open_files_routed(
        &mut self,
        files: Vec<OpenFile>,
        source: Source,
        fallback: Option<BlockSpec>,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        if files.is_empty() {
            return;
        }
        if let Some(block) = self.file_block_for(&source) {
            let mut shown = false;
            for f in &files {
                shown |= self.open_file_as_tab(block, f.clone());
            }
            if shown {
                self.show_block(block);
                return;
            }
        }
        let spec = fallback.or_else(|| BlockSpec::file_block(files, 0, source));
        if let Some(spec) = spec {
            self.open_beside(spec, area, m, ppp);
        }
    }

    /// The file block of `source` in the main window (and its detached blocks) that was
    /// focused last, if any.
    fn file_block_for(&self, source: &Source) -> Option<BlockId> {
        let recent = self.recent_windows();
        let last = |w: WindowId| self.win_state(w).and_then(|s| s.last_blocks_tab);
        let main = crate::opening::target(&self.session, self.win.id, &last, &recent)?.window;
        let belongs = |w: WindowId| {
            w == main
                || self.session.window(w).is_some_and(|win| win.is_detached())
                    && crate::opening::target(&self.session, w, &last, &recent)
                        .is_some_and(|t| t.window == main)
        };
        let candidates: Vec<BlockId> = self
            .views
            .iter()
            .filter(|(b, st)| {
                st.file_tabs()
                    .is_some_and(|ft| same_source(source, ft.source().source()))
                    && self
                        .session
                        .locate_block(**b)
                        .is_some_and(|(w, _)| belongs(w))
            })
            .map(|(b, _)| *b)
            .collect();
        most_recent(&candidates, &|b| {
            self.focus_ranks.get(&b).copied().unwrap_or(0)
        })
    }

    /// Focuses `block`, makes its tab the active one and brings its window to the front.
    pub(crate) fn show_block(&mut self, block: BlockId) {
        let Some((wid, tab)) = self.session.locate_block(block) else {
            return;
        };
        if let Some(w) = self.session.window_mut(wid) {
            let _ = w.activate(tab);
        }
        if let Some(t) = self.session.tab_mut(tab) {
            let _ = t.focus(block);
        }
        self.focus_seq += 1;
        self.focus_ranks.insert(block, self.focus_seq);
        if wid == self.win.id {
            self.win.scroll_to_active = true;
        } else if let Some(ws) = self.windows.get_mut(&wid) {
            ws.scroll_to_active = true;
            ws.bring_to_front = true;
        }
        (self.waker)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_files_and_logs_route_others_do_not() {
        let mut f = OpenFile::new("/a/b.txt");
        f.view = FileView::Editor;
        let spec = BlockSpec::file(f.clone()).with_source(Source::remote("web"));
        assert_eq!(single_file(&spec), Some((f, Source::remote("web"))));

        let log = BlockSpec::log("/var/log/x.log").with_source(Source::remote("web"));
        let (lf, src) = single_file(&log).unwrap();
        assert_eq!(
            (lf.path.as_str(), lf.view),
            ("/var/log/x.log", FileView::Log)
        );
        assert_eq!(src, Source::remote("web"));

        assert!(single_file(&BlockSpec::directory("/a")).is_none());
        let two = BlockSpec::file_block(
            vec![OpenFile::new("/a"), OpenFile::new("/b")],
            0,
            Source::Local,
        )
        .unwrap();
        assert!(single_file(&two).is_none());
    }

    #[test]
    fn the_block_focused_last_wins() {
        let (a, b, c) = (BlockId(1), BlockId(2), BlockId(3));
        let ranks = |x: BlockId| match x.0 {
            1 => 5,
            2 => 9,
            _ => 0,
        };
        assert_eq!(most_recent(&[a, b, c], &ranks), Some(b));
        assert_eq!(most_recent(&[c], &ranks), Some(c));
        // Never focused: the first one.
        assert_eq!(most_recent(&[c, BlockId(4)], &|_| 0), Some(c));
        assert_eq!(most_recent(&[], &ranks), None);
    }
}
