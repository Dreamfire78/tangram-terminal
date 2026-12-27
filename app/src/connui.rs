//! The connections block: drawing, mouse and keyboard routing, and what its commands do
//! in the app (open blocks, reconnect, disconnect, write `connections.toml`). The state and the
//! keyboard logic are in `connview.rs`.
//!
//! This file holds the shared constants and helpers; the parts are in `connui/`: `paint` (the
//! block and its tabs), `list` and `rows` (lists and rows), `buttons`, `form` (the form of a
//! connection and the confirmation), `sessions` (sessions and the tab question), `keys`,
//! `host` / `popup` (the block and the status bar popup as seen from the app), `open`, `cmd` and
//! `save` (what the commands do), and the import, multi and team dialogs.

use crate::blockstate::ConnHost;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tangram_config::Key;

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind, ViewportId,
    pos2, vec2,
};
use tangram_config::OwnSsh;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText};
use tangram_layout::{BlockId, BlockSpec, Connection, WindowId};

use tangram_ssh::{ConnState, ConnectionKey, ShellStatus};

use crate::app::{GAP, NoticeSource, TangramApp, to_layout};
use crate::connview::{
    Btn, BtnAct, Confirm, ConnCmd, ConnView, Focus, FormGroup, FormOutcome, Link, ListCtx, MRow,
    ManageItem, OpenItem, OpenRow, Section, SshInfo, Target, ValidateCtx, filter_manage,
    format_duration, manage_items, open_rows, row_key,
};
use crate::inputs;
use crate::palette::{AppColor, Tok};
use crate::remote;
use crate::render::Metrics;
use crate::sesslist::PanelAct;
use crate::sessmanage::Purpose;
use crate::style::{self, Tone};
use crate::tabchoice::{OpenWhat, TabDest};
use crate::tiles::{LINK_BUSY, LINK_DOWN, LINK_UP};
use crate::view::ui::{ACCENT, ButtonLook, DIM, TEXT};
use crate::view::ui::{
    BG, BTN, BTN_HOVER, DIM_SELECTED, ERROR, HOVER, LINE, MUTED, OK_TEXT, PANEL, SELECTED,
};
use crate::view::zscale::sc;

mod buttons;
mod cmd;
mod form;
mod host;
mod import_ui;
mod keys;
mod list;
mod multi_ui;
mod open;
mod paint;
mod popup;
mod rows;
mod save;
mod sessions;
mod tagchips;
mod team_ui;
pub(crate) mod team_write;

use buttons::*;
use form::*;
use keys::*;
use list::*;
use paint::*;
use rows::*;
use sessions::*;
pub(crate) use sessions::{ChoicePainted, paint_choice};
pub(crate) use tagchips::{more_tags_tip, paint_tag_chips};

const TAB_H: f32 = 28.0;
/// Gap between the section tabs.
const TAB_GAP: f32 = 4.0;

/// How the two section tabs are laid out in `avail` points: `text_full` and `text_short` are the
/// text widths with and without the counts. Returns whether to use the short labels and the
/// padding of a tab: the full labels with generous padding if they fit, else tighter, else the
/// short labels (tight if needed). The last flag is `false` if nothing fits: the caller then
/// shrinks both tabs in proportion and shortens the labels.
fn tab_variant(text_full: &[f32], text_short: &[f32], avail: f32) -> (bool, f32, bool) {
    // A little reserve: measured and drawn widths differ by rounding.
    let fits = |t: &[f32], pad: f32| {
        let n = t.len() as f32;
        t.iter().sum::<f32>() + n * pad + (n - 1.0) * sc(TAB_GAP) + 4.0 <= avail
    };
    for (short, pad) in [(false, 24.0), (false, 12.0), (true, 24.0), (true, 12.0)] {
        if fits(if short { text_short } else { text_full }, pad) {
            return (short, pad, true);
        }
    }
    (true, 12.0, false)
}

const SEARCH_H: f32 = 26.0;
const BTN_H: f32 = 28.0;
const INFO_H: f32 = 20.0;
const OPEN_ROW_H: f32 = 28.0;
const MANAGE_ROW_H: f32 = 26.0;

pub(crate) fn link_color(l: Link) -> Color32 {
    match l {
        Link::Up => LINK_UP.c(),
        Link::Busy => LINK_BUSY.c(),
        Link::Down => LINK_DOWN.c(),
    }
}

/// What drawing the block produced.
#[derive(Default)]
pub(crate) struct Painted {
    pub cmds: Vec<ConnCmd>,
    /// Look again at this time (durations, scrolling).
    pub wait: Option<Duration>,
    /// The mouse was pressed inside the block (focus it).
    pub pressed: bool,
    /// The tab "Geheimnisse" is shown: where its content goes.
    pub secrets: Option<Rect>,
}

fn font(size: f32) -> FontId {
    FontId::new(size * crate::view::zscale::get(), FontFamily::Proportional)
}

/// `text` cut to at most `max_w` points with "…" at the end (unchanged if it fits).
fn fit_text(p: &egui::Painter, text: &str, size: f32, max_w: f32) -> String {
    crate::view::status::ellipsize_keep_spaces(text, max_w, &|t| text_width(p, t, size))
}

fn text_width(p: &egui::Painter, text: &str, size: f32) -> f32 {
    p.layout_no_wrap_data(text, font(size), Color32::WHITE)
        .size()
        .x
}

/// State of the tab "Geheimnisse" of one connections block: the section's own state and the
/// rows for its messages.
pub(crate) struct SecretsTab {
    state: crate::settings::secrets::State,
    rows: crate::settings::Rows,
}

/// Tells the tab "Geheimnisse" of connections view `id` apart from the others shown at the same time (and from the
/// settings tab, place 0) in egui's memory.
fn secrets_place(id: ConnHost) -> u64 {
    Id::unique(("conn-secrets-place", id)).value()
}

impl SecretsTab {
    /// A fresh tab for connections view `id` (nothing typed yet).
    pub(crate) fn new(id: ConnHost) -> Self {
        Self {
            state: crate::settings::secrets::State::at_place(secrets_place(id)),
            rows: crate::settings::Rows::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tab_variant;

    #[test]
    fn tabs_shrink_step_by_step() {
        let (full, short) = ([80.0, 110.0], [50.0, 80.0]);
        assert_eq!(tab_variant(&full, &short, 400.0), (false, 24.0, true));
        assert_eq!(tab_variant(&full, &short, 240.0), (false, 12.0, true));
        assert_eq!(tab_variant(&full, &short, 210.0), (true, 24.0, true));
        assert_eq!(tab_variant(&full, &short, 170.0), (true, 12.0, true));
        assert_eq!(tab_variant(&full, &short, 100.0), (true, 12.0, false));
    }
}
