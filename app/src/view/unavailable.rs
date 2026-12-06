//! A view block whose source this version cannot provide: a session written by a newer
//! version (M5: files or processes of a remote machine) or a damaged entry. The block says so
//! and keeps its spec; nothing on this machine is touched (a remote path must never be read as
//! a local one).

use std::time::Instant;

use eframe::egui::{self, Align2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::BlockSpec;

use super::{BlockContent, Chip, Host, KeyPress, Painted, ui};
use crate::style::{self, Tone};
use crate::tiles::BlockGeom;

/// What the block says.
fn text() -> Text {
    t::blocks::unavailable()
}

pub(crate) struct Unavailable {
    spec: BlockSpec,
}

impl Unavailable {
    pub fn new(spec: BlockSpec) -> Self {
        Self { spec }
    }

    /// The file or folder of the block, if it has one.
    fn path(&self) -> Option<&str> {
        match &self.spec {
            BlockSpec::Directory { path, .. } | BlockSpec::Log { path, .. } => Some(path),
            BlockSpec::File { file, .. } => Some(&file.path),
            _ => None,
        }
    }
}

impl BlockContent for Unavailable {
    fn chip(&self) -> Option<Chip> {
        Some(match self.spec {
            BlockSpec::System { .. } | BlockSpec::Processes { .. } => Chip {
                label: t::blocks::chip_system(),
                tone: Tone::System,
            },
            _ => Chip {
                label: t::blocks::chip_files(),
                tone: Tone::Files,
            },
        })
    }

    fn title(&self) -> String {
        crate::closing::kind_label(&self.spec).resolve()
    }

    fn tooltip(&self) -> String {
        match self.path() {
            Some(p) if !p.is_empty() => format!("{p}\n{}", text().resolve()),
            _ => text().resolve(),
        }
    }

    fn paint(
        &mut self,
        _host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        _active: bool,
        _now: Instant,
    ) -> Painted {
        // No own block zoom: the global zoom only.
        let _z = super::zscale::Scope::global();
        let body = g.body;
        let p = ui.painter_at(body);
        p.rect_filled(
            body,
            style::round_bottom(style::RADIUS),
            crate::glass::bg(ui::BG.c()),
        );
        let inner = body.shrink2(vec2(16.0, 12.0) * super::zscale::get());
        let mut text = text();
        if let Some(path) = self.path().filter(|p| !p.is_empty()) {
            text = t::dir::join_lines(t::dir::join_lines(text, ""), path);
        }
        let galley = p.layout_t(&text, ui::font(13.0), ui::DIM.c(), inner.width().max(40.0));
        let at = Align2::CENTER_CENTER
            .align_size_within_rect(galley.size(), inner)
            .min;
        p.galley(at, galley, ui::DIM.c());
        Painted::default()
    }

    fn key(&mut self, _host: &mut Host, _k: &KeyPress) -> bool {
        false
    }

    fn text(&mut self, _host: &mut Host, _text: &str) {}

    /// Unchanged, so that the session keeps the block as it was loaded.
    fn spec(&self) -> Option<BlockSpec> {
        Some(self.spec.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_spec_it_was_loaded_with() {
        let j = r#"{"type":"file","path":"/etc/hosts","view":"editor","source":{"kind":"ssh","name":"web"},"below":{"type":"directory","path":"/etc","source":{"kind":"ssh","name":"web"}}}"#;
        let spec: BlockSpec = serde_json::from_str(j).unwrap();
        let v = Unavailable::new(spec.clone());
        assert_eq!(v.spec(), Some(spec));
        assert_eq!(v.title(), "Editor");
        assert!(v.tooltip().starts_with("/etc/hosts\n"));
    }
}
