//! The connections block on the block view interface.
//!
//! Its state stays with the block (`blockstate.rs`, `ConnHost::Block`): the same drawing and keyboard
//! logic (`connui.rs`, `connview.rs`) serves the status bar popup and the settings section,
//! which are no blocks. This view connects that logic to the interface: header, drawing,
//! keys, text and cleaning up when the block closes.

use std::time::Instant;

use eframe::egui;
use tangram_i18n::t;
use tangram_layout::BlockSpec;

use super::{BlockContent, Host, KeyPress, Painted};
use crate::tiles::BlockGeom;

pub(crate) struct ConnContent {
    /// Block zoom in percent.
    zoom: u16,
}

impl ConnContent {
    /// The view for block `host.block`; makes sure its state exists.
    pub fn new(host: &mut Host, zoom: u16) -> Self {
        host.conn_open();
        Self { zoom }
    }
}

impl BlockContent for ConnContent {
    fn shows_location(&self) -> bool {
        false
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
            wait: host.conn_paint(ui, g, active, now),
        }
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        // The connections logic runs the shortcuts it does not use itself. Keys it leaves alone (letters, digits,
        // Space in the list) must arrive as text: reporting them as used would swallow the text.
        // A `block:zoom-*` shortcut run from there changes the zoom it hands back.
        let (used, zoom) = host.conn_key(k, self.zoom);
        self.zoom = zoom;
        used
    }

    fn text(&mut self, host: &mut Host, text: &str) {
        // A text field of the view has the keyboard: egui puts the text there.
        if host.field_focus() {
            return;
        }
        host.conn_text(text);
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
        host.conn_close();
    }
}
