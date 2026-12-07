//! The view of a file that cannot be shown: name, size, type, change time and a
//! button "Open with default program". Nothing starts without that click. It is replaced
//! for known types (editor, Markdown, image, CSV); it stays for all other files.

use std::time::Instant;

use eframe::egui::{self, Align2, Id, Rect, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::BlockId;

use super::dir::model::Row;
use super::dir::platform;
use super::ui::{self, font};
use super::zscale::sc;
use super::{BlockContent, Host, KeyPress, Painted, ViewAction};
use crate::menu::{MenuCmd, MenuRow};
use crate::style;
use crate::tiles::BlockGeom;

/// Entries of the block menu.
const ITEM_OPEN: u32 = 1;
const ITEM_SHOW: u32 = 2;
const ITEM_BACK: u32 = 3;

pub(crate) struct FileInfoView {
    row: Row,
    /// Opening failed.
    error: Option<Text>,
    /// The file is on this machine: programs and Explorer are offered (not for a remote
    /// machine).
    local: bool,
    /// "Open anyway" (as text) is offered: only in a file view, which can show the editor.
    open_as_text: bool,
    /// "Open anyway" was clicked; taken by the file view.
    open_as_text_clicked: bool,
}

impl FileInfoView {
    pub fn new(row: Row, local: bool) -> Self {
        Self {
            row,
            error: None,
            local,
            open_as_text: false,
            open_as_text_clicked: false,
        }
    }

    /// Offers "Open anyway": the file view opens it in the editor as text.
    pub fn offer_open_as_text(mut self) -> Self {
        self.open_as_text = true;
        self
    }

    /// Whether "Open anyway" was clicked since the last call.
    pub fn take_open_as_text(&mut self) -> bool {
        std::mem::take(&mut self.open_as_text_clicked)
    }

    fn open(&mut self) {
        if self.local {
            self.error = platform::open_with_default(&self.row.entry.path).err();
        }
    }

    fn show(&mut self) {
        if self.local {
            self.error = platform::show_in_file_manager(&self.row.entry.path).err();
        }
    }
}

impl BlockContent for FileInfoView {
    fn title(&self) -> String {
        self.row.entry.name.clone()
    }

    fn tooltip(&self) -> String {
        self.row.entry.path.clone()
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        let row = |label: Text, icon, item| MenuRow {
            label: Some(label),
            icon,
            shortcut: String::new(),
            cmd: Some(MenuCmd::View(block, item)),
        };
        let mut v = Vec::new();
        if self.local {
            v.push(row(
                t::dir::menu_open_default(),
                "up-right-from-square",
                ITEM_OPEN,
            ));
            v.push(row(
                t::dir::menu_show_in_explorer(),
                "folder-open",
                ITEM_SHOW,
            ));
        }
        v.push(MenuRow {
            label: Some(t::dir::menu_back_to_folder()),
            icon: "arrow-left",
            shortcut: "Alt+←".to_owned(),
            cmd: Some(MenuCmd::View(block, ITEM_BACK)),
        });
        v
    }

    fn menu_item(&mut self, host: &mut Host, item: u32) {
        match item {
            ITEM_OPEN => self.open(),
            ITEM_SHOW => self.show(),
            ITEM_BACK => host.act(ViewAction::Close),
            _ => {}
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
        let w = (body.width() - sc(32.0)).clamp(sc(120.0), sc(520.0));
        let x = body.center().x - w / 2.0;
        let mut y = body.min.y + (body.height() * 0.18).clamp(sc(16.0), sc(80.0));
        let e = &self.row.entry;
        crate::icons::paint(
            &p,
            super::dir::format::icon_of(e),
            pos2(body.center().x, y + sc(22.0)),
            sc(40.0),
            ui::DIM.c(),
        );
        y += sc(58.0);
        let name = p.layout_t(Text::data(e.name.clone()), font(16.0), ui::STRONG.c(), w);
        p.galley(
            pos2(body.center().x - name.size().x / 2.0, y),
            name.clone(),
            ui::STRONG.c(),
        );
        y += name.size().y + sc(6.0);
        p.text_t(
            pos2(body.center().x, y + sc(8.0)),
            Align2::CENTER_CENTER,
            t::dir::fi_cannot_show(),
            font(13.0),
            ui::DIM.c(),
        );
        y += sc(30.0);
        let label_w = sc(80.0);
        for (label, value) in [
            (t::dir::col_size(), self.row.size.clone()),
            (t::dir::col_type(), self.row.kind.clone()),
            (t::dir::col_modified(), self.row.modified.clone()),
            (t::dir::label_path(), Text::data(&e.path)),
        ] {
            if value.resolve().is_empty() {
                continue;
            }
            p.text_t(
                pos2(x, y + sc(9.0)),
                Align2::LEFT_CENTER,
                &label,
                font(13.0),
                ui::MUTED.c(),
            );
            let v = p.layout_t(&value, font(13.0), ui::TEXT.c(), w - label_w);
            let h = v.size().y.max(sc(18.0));
            p.galley(pos2(x + label_w, y), v, ui::TEXT.c());
            y += h + sc(4.0);
        }
        y += sc(14.0);
        if self.open_as_text {
            let label = t::files::ask_open_anyway();
            let bw = ui::button_width(&p, &label);
            let r = Rect::from_min_size(pos2(body.center().x - bw / 2.0, y), vec2(bw, sc(30.0)));
            if ui::button(
                ui,
                &p,
                r,
                Id::unique(("fileinfo-text", g.id)),
                &label,
                false,
                false,
                true,
            ) {
                self.open_as_text_clicked = true;
            }
            // Wrapped to the block width: a narrow block must not clip the hint.
            let tip = p.layout_t(t::files::raw_open_tip(), font(12.0), ui::MUTED.c(), w);
            let tip_h = tip.size().y;
            p.galley(
                pos2(body.center().x - tip.size().x / 2.0, r.max.y + sc(4.0)),
                tip,
                ui::MUTED.c(),
            );
            y += sc(30.0) + sc(4.0) + tip_h + sc(14.0);
        }
        if self.local {
            let label = t::dir::menu_open_default();
            let bw = ui::button_width(&p, &label);
            let r = Rect::from_min_size(pos2(body.center().x - bw / 2.0, y), vec2(bw, sc(30.0)));
            if ui::button(
                ui,
                &p,
                r,
                Id::unique(("fileinfo-open", g.id)),
                &label,
                false,
                false,
                true,
            ) {
                self.open();
            }
            y += sc(44.0);
        }
        if let Some(err) = &self.error {
            let galley = p.layout_t(err, font(13.0), ui::ERROR.c(), w);
            p.galley(
                pos2(body.center().x - galley.size().x / 2.0, y),
                galley,
                ui::ERROR.c(),
            );
        }
        Painted::default()
    }

    fn mouse_back(&self) -> bool {
        true
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        use egui::Key;
        let back = (k.mods.alt && !k.mods.ctrl && k.key == Key::ArrowLeft)
            || (k.mods.is_none() && matches!(k.key, Key::Backspace | Key::Escape));
        if back {
            host.act(ViewAction::Close);
            return true;
        }
        false
    }

    fn text(&mut self, _host: &mut Host, _text: &str) {}
}
