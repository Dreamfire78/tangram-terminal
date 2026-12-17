//! The question before a directory block opens a network path the user did not type himself
//! (the working directory a shell reported, a widget): "Öffnen" shows the
//! directory view in the same block, "Abbrechen" closes the block. Until the answer nothing
//! touches the path (no `metadata`, no listing).

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Id, Rect, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::{BlockId, BlockSpec};

use super::dir::DirView;
use super::source::SourceHandle;
use super::{BlockContent, HeaderToggle, Host, KeyPress, Painted, ViewAction, ui};
use crate::menu::MenuRow;
use crate::style;
use crate::tiles::BlockGeom;

/// The question, then the directory view it opened.
pub(crate) struct NetAsk {
    spec: BlockSpec,
    /// Where the folder is.
    src: Arc<SourceHandle>,
    path: String,
    /// Keyboard position: `true` = "Öffnen", `false` = "Abbrechen" (the default).
    on_open: bool,
    inner: Option<Box<dyn BlockContent>>,
}

/// "dem Server „srv“" for a UNC path, else "dem Server dieses Netzlaufwerks" (also used by the
/// question before a terminal starts in a network folder, `netstart.rs`).
pub(crate) fn target_text(path: &str) -> Text {
    match crate::ipc::server_of(path) {
        Some(s) => t::blocks::target_server(s),
        None => t::blocks::target_drive(),
    }
}

/// The text of the question.
pub(crate) fn question(path: &str) -> Text {
    t::blocks::netask_question(path, target_text(path))
}

impl NetAsk {
    /// The button with the keyboard as [`two_key`](crate::dialog_keys::two_key) counts them: 0 = "Öffnen",
    /// 1 = "Abbrechen".
    fn focus(&self) -> usize {
        usize::from(!self.on_open)
    }

    pub fn new(spec: BlockSpec, src: Arc<SourceHandle>) -> Self {
        let path = match &spec {
            BlockSpec::Directory { path, .. } => path.clone(),
            _ => String::new(),
        };
        Self {
            spec,
            src,
            path,
            on_open: false,
            inner: None,
        }
    }

    fn answer(&mut self, host: &mut Host, open: bool) {
        if !open {
            host.act(ViewAction::CloseBlock);
            return;
        }
        self.inner = Some(Box::new(DirView::new(self.src.clone(), &self.spec)));
    }
}

impl BlockContent for NetAsk {
    fn title(&self) -> String {
        match &self.inner {
            Some(v) => v.title(),
            None => std::path::Path::new(&self.path)
                .file_name()
                .map_or_else(|| self.path.clone(), |n| n.to_string_lossy().into_owned()),
        }
    }

    fn tooltip(&self) -> String {
        match &self.inner {
            Some(v) => v.tooltip(),
            None => self.path.clone(),
        }
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        self.inner
            .as_ref()
            .map(|v| v.menu(block))
            .unwrap_or_default()
    }

    fn menu_item(&mut self, host: &mut Host, item: u32) {
        if let Some(v) = &mut self.inner {
            v.menu_item(host, item);
        }
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        if let Some(v) = &mut self.inner {
            return v.paint(host, ui, g, active, now);
        }
        // The question has no own block zoom: the global zoom only.
        let _z = super::zscale::Scope::global();
        let sc = super::zscale::sc;
        let body = g.body;
        let p = ui.painter_at(body);
        p.rect_filled(
            body,
            style::round_bottom(style::RADIUS),
            crate::glass::bg(ui::BG.c()),
        );
        let inner = body.shrink2(vec2(sc(16.0), sc(12.0)));
        let galley = p.layout_t(
            question(&self.path),
            ui::font(13.0),
            ui::TEXT.c(),
            inner.width().max(40.0),
        );
        let text_h = galley.size().y;
        // The buttons stay visible: side by side, or one below the other in a narrow block;
        // the text above them is cut off if the block is too low.
        let labels = [t::blocks::netask_open(), t::blocks::netask_cancel()];
        let widths = labels.each_ref().map(|l| ui::button_width(&p, l));
        let row = widths[0] + sc(8.0) + widths[1] <= inner.width();
        let buttons_h = if row { sc(26.0) } else { sc(26.0 * 2.0 + 6.0) };
        let y0 = (inner.min.y + text_h + sc(14.0))
            .min(inner.max.y - buttons_h)
            .max(inner.min.y);
        let text_clip = Rect::from_min_max(inner.min, pos2(inner.max.x, y0 - sc(6.0)));
        p.with_clip_rect(text_clip.intersect(body))
            .galley(inner.min, galley, ui::TEXT.c());
        let (mut x, mut y) = (inner.min.x, y0);
        let mut clicked = None;
        for (i, label) in labels.iter().enumerate() {
            let w = widths[i];
            if i > 0 && !row {
                x = inner.min.x;
                y += sc(32.0);
            }
            let r = Rect::from_min_size(pos2(x, y), vec2(w, sc(26.0)));
            let focus = active && (i == 0) == self.on_open;
            if ui::button(
                ui,
                &p,
                r,
                Id::unique(("netask", host.block, i)),
                label,
                false,
                focus,
                true,
            ) {
                clicked = Some(i == 0);
            }
            x += w + sc(8.0);
        }
        // The keys of the question below the buttons, when the block is high enough.
        if active
            && let Some(h) = crate::dialog_keys::layout(
                &p,
                &crate::dialog_keys::two_hints(&labels[0], &labels[1], self.focus()),
                ui::MUTED.c(),
                inner.width(),
            )
        {
            let hy = y + sc(26.0) + sc(6.0);
            if hy + h.size().y <= body.max.y - sc(4.0) {
                p.galley(pos2(inner.min.x, hy), h, ui::MUTED.c());
            }
        }
        if let Some(open) = clicked {
            self.answer(host, open);
            return Painted {
                wait: Some(Duration::ZERO),
            };
        }
        Painted::default()
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        if let Some(v) = &mut self.inner {
            return v.key(host, k);
        }
        if k.mods.ctrl || k.mods.alt || k.mods.command {
            return false;
        }
        // The table of the questions with two buttons ("Öffnen" is the action, "Abbrechen" keeps things as
        // they are); the hints under the buttons read the same one.
        match crate::dialog_keys::two_key(k.key, self.focus()) {
            Some(crate::dialog_keys::TwoKey::Switch) => self.on_open = !self.on_open,
            Some(crate::dialog_keys::TwoKey::Answer(open)) => self.answer(host, open),
            None => return false,
        }
        true
    }

    fn text(&mut self, host: &mut Host, text: &str) {
        if let Some(v) = &mut self.inner {
            v.text(host, text);
        }
    }

    /// Before the answer the session gets a directory block without a path (= the home
    /// folder), so a restart before the answer never opens the network path unasked.
    fn spec(&self) -> Option<BlockSpec> {
        match &self.inner {
            Some(v) => v.spec(),
            None => Some(BlockSpec::directory("").with_source(self.src.source().clone())),
        }
    }

    fn can_back(&self) -> bool {
        self.inner.as_ref().is_some_and(|v| v.can_back())
    }

    fn back_leaves(&self) -> bool {
        self.inner.as_ref().is_some_and(|v| v.back_leaves())
    }

    fn mouse_back(&self) -> bool {
        self.inner.as_ref().is_some_and(|v| v.mouse_back())
    }

    fn back(&mut self, host: &mut Host) {
        if let Some(v) = &mut self.inner {
            v.back(host);
        }
    }

    fn close(&mut self, host: &mut Host) {
        if let Some(v) = &mut self.inner {
            v.close(host);
        }
    }

    fn header_toggle(&self) -> Option<HeaderToggle> {
        self.inner.as_ref().and_then(|v| v.header_toggle())
    }

    fn unsaved(&self) -> Option<String> {
        self.inner.as_ref().and_then(|v| v.unsaved())
    }

    fn save_unsaved(&mut self, host: &mut Host) {
        if let Some(v) = &mut self.inner {
            v.save_unsaved(host);
        }
    }

    fn saving(&self) -> bool {
        self.inner.as_ref().is_some_and(|v| v.saving())
    }

    fn poll_saving(&mut self, host: &mut Host) {
        if let Some(v) = &mut self.inner {
            v.poll_saving(host);
        }
    }

    fn zoom_percent(&self) -> Option<u16> {
        self.inner.as_ref().and_then(|v| v.zoom_percent())
    }

    fn set_zoom(&mut self, old: u16, new: u16) {
        if let Some(v) = &mut self.inner {
            v.set_zoom(old, new);
        }
    }

    fn rescale(&mut self, ratio: f32) {
        if let Some(v) = &mut self.inner {
            v.rescale(ratio);
        }
    }
}

#[cfg(test)]
mod tests {
    // UNC paths and drive letters are Windows network paths; elsewhere they are plain names.
    #[cfg(windows)]
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_question_names_path_and_server() {
        use tangram_i18n::Lang;
        let q = question(r"\\srv\share\dir").resolve_in(Lang::De);
        assert!(q.starts_with("Netzwerkpfad öffnen?"));
        assert!(q.contains(r"\\srv\share\dir"));
        assert!(q.contains("„srv“"));
        let q = question(r"Z:\dir").resolve_in(Lang::De);
        assert!(q.contains("Netzlaufwerks"));
        let q = question(r"\\srv\share\dir").resolve_in(Lang::En);
        assert!(q.starts_with("Open network path?"));
        assert!(q.contains("“srv”"));
    }

    #[cfg(windows)]
    #[test]
    fn nothing_is_open_before_the_answer() {
        let sources = crate::view::source::Sources::new(Arc::new(|| {}));
        let a = NetAsk::new(
            BlockSpec::directory(r"\\srv\share\dir"),
            sources.local().clone(),
        );
        assert!(a.inner.is_none());
        assert!(!a.on_open, "the default is „Abbrechen“");
        assert_eq!(
            a.spec(),
            Some(BlockSpec::directory("")),
            "a restart before the answer shows the home folder, not the network path"
        );
        assert_eq!(
            a.spec,
            BlockSpec::directory(r"\\srv\share\dir"),
            "kept for „Öffnen“"
        );
        assert_eq!(a.title(), "dir");
        assert_eq!(a.tooltip(), r"\\srv\share\dir");
    }
}
