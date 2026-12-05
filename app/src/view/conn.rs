//! The connections block on the block view interface.
//!
//! Its state stays in `TangramApp::conn_views` under the block id: the same drawing and keyboard
//! logic (`connui.rs`, `connview.rs`) serves the status bar popup and the settings section,
//! which are no blocks. This view connects that logic to the interface: header, drawing,
//! keys, text and cleaning up when the block closes.

use std::time::Instant;

use eframe::egui;
use tangram_i18n::t;
use tangram_layout::BlockSpec;

use super::{BlockContent, Chip, Host, KeyPress, Painted};
use crate::tiles::BlockGeom;

pub(crate) struct ConnContent {
    /// Block zoom in percent.
    zoom: u16,
}

impl ConnContent {
    /// The view for block `host.block`; makes sure its state exists.
    pub fn new(host: &mut Host, zoom: u16) -> Self {
        host.app.conn_views.entry(host.block).or_default();
        Self { zoom }
    }
}

impl BlockContent for ConnContent {
    fn chip(&self) -> Option<Chip> {
        None
    }

    fn title(&self) -> String {
        t::blocks::conn_title().resolve()
    }

    fn tooltip(&self) -> String {
        t::blocks::conn_tooltip().resolve()
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        let _z = super::zscale::Scope::new(self.zoom);
        Painted {
            wait: host.app.conn_body(ui, g, active, now),
        }
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        // The connections logic runs the shortcuts it does not use itself. Keys it leaves alone (letters, digits,
        // Space in the list) must arrive as text: reporting them as used would swallow the text.
        // While this view is taken out of the block's views, `block:zoom-*` run by that shortcut changes
        // `taken_view_zoom`.
        host.app.taken_view_zoom = Some((host.block, self.zoom));
        let used = host.app.conn_key(
            host.block, k.key, k.physical, k.mods, k.area, &k.m, k.ppp, k.now,
        );
        if let Some((_, z)) = host.app.taken_view_zoom.take() {
            self.zoom = z;
        }
        used
    }

    fn text(&mut self, host: &mut Host, text: &str) {
        // A text field of the view has the keyboard: egui puts the text there.
        if host.app.win.field_focus {
            return;
        }
        if let Some(v) = host.app.conn_views.get_mut(&host.block) {
            v.text(text);
        }
    }

    fn spec(&self) -> Option<BlockSpec> {
        Some(BlockSpec::Connections {
            zoom_percent: self.zoom,
        })
    }

    fn zoom_percent(&self) -> Option<u16> {
        Some(self.zoom)
    }

    fn set_zoom(&mut self, _old: u16, new: u16) {
        self.zoom = new;
    }

    fn close(&mut self, host: &mut Host) {
        host.app.conn_views.remove(&host.block);
    }
}
