//! Drawing and mouse of the directory block: path line (breadcrumbs or text field), filter
//! bar, message, column headers, the list (only the visible rows are drawn), status line and
//! the questions (name prompt, delete confirmation) over the list.

use std::time::Instant;

use eframe::egui::{self, Align2, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use tangram_fs::PathStyle;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::DirSort;

use super::{ConfirmKind, DirView, Mode, PromptKind, item};
use crate::style;
use crate::tiles::BlockGeom;
use crate::view::lineedit::text_width;
use crate::view::ui::{self, font};
use crate::view::zscale::{mono, sc};
use crate::view::{Host, Painted, ViewAction};

const TOOL_H: f32 = 32.0;
const FILTER_H: f32 = 30.0;
const HEAD_H: f32 = 24.0;
pub(super) const ROW_H: f32 = 22.0;
const STATUS_H: f32 = 22.0;
const NAV_BTN: f32 = 24.0;
const COL_SIZE: f32 = 80.0;
const COL_MODIFIED: f32 = 126.0;
const COL_KIND: f32 = 120.0;
const COL_RIGHTS: f32 = 92.0;

/// One part of the path line: label and the folder it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Crumb {
    pub label: String,
    pub path: String,
}

/// The parts of `path` under the path rules `style`: `C:\Users\anna` -> `C:`, `Users`, `anna`; UNC paths start
/// with `\\server\share`, POSIX paths with `/`.
pub(crate) fn crumbs(style: PathStyle, path: &str) -> Vec<Crumb> {
    style
        .crumbs(path)
        .into_iter()
        .map(|c| Crumb {
            label: c.label,
            path: c.path,
        })
        .collect()
}

/// Standard widths of size, modified, kind and rights (unzoomed points).
const COL_STD: [f32; 4] = [COL_SIZE, COL_MODIFIED, COL_KIND, COL_RIGHTS];

/// Column widths the user set by dragging (unzoomed points); size, modified, kind, rights. They are not
/// stored: they last as long as the block.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ColWidths([Option<f32>; 4]);

impl ColWidths {
    /// The widths in zoomed points.
    fn scaled(&self) -> [f32; 4] {
        let mut w = [0.0; 4];
        for (i, w) in w.iter_mut().enumerate() {
            *w = sc(self.0[i].unwrap_or(COL_STD[i]));
        }
        w
    }

    fn std(&self, i: usize) -> f32 {
        self.0[i].unwrap_or(COL_STD[i])
    }

    fn set(&mut self, i: usize, w: f32) {
        self.0[i] = Some(w);
    }

    fn reset(&mut self, i: usize) {
        self.0[i] = None;
    }
}

/// The name column keeps this much (zoomed: times the factor) when columns are shown.
const NAME_KEEP: f32 = 140.0;

/// Which columns fit into `width` (size, modified, kind, rights).
pub(crate) fn columns(width: f32, rights: bool, ov: &ColWidths) -> [bool; 4] {
    let mut on = [true, true, true, rights];
    let widths = ov.scaled();
    // Drop rights, then type, then modified, then size until the name keeps 140 points.
    for drop in [3, 2, 1, 0] {
        let used: f32 = (0..4).filter(|&i| on[i]).map(|i| widths[i]).sum();
        if width - used >= sc(NAME_KEEP) {
            break;
        }
        on[drop] = false;
    }
    on
}

/// Where a context menu opened by keyboard appears: below the row with the cursor.
pub(super) fn cursor_menu_anchor(v: &DirView) -> Option<Rect> {
    let list = v.list_rect;
    if !list.is_positive() {
        return None;
    }
    let row = v.model.cursor_row().unwrap_or(0) as f32;
    let y = (list.min.y + (row + 1.0) * v.row_h() - v.scroll).clamp(list.min.y, list.max.y);
    // Called from key handling: outside the zoom scope, so the factor comes from the model.
    let z = crate::view::zscale::combined(crate::view::zscale::global(), v.model.zoom);
    Some(Rect::from_min_size(
        pos2(list.min.x + 40.0 * z, y),
        Vec2::ZERO,
    ))
}

fn pointer_menu(ui: &egui::Ui) -> Rect {
    let pos = ui.input(|i| i.pointer.interact_pos()).unwrap_or(Pos2::ZERO);
    Rect::from_min_size(pos, Vec2::ZERO)
}

pub(super) fn paint(
    v: &mut DirView,
    host: &mut Host,
    ui: &egui::Ui,
    g: &BlockGeom,
    active: bool,
    now: Instant,
) -> Painted {
    let body = g.body;
    let block = host.block;
    let p = ui.painter_at(body);
    p.rect_filled(
        body,
        style::round_bottom(style::RADIUS),
        crate::glass::bg(ui::BG.c()),
    );
    v.body_rect = body;
    let question = DirView::question_open(host);
    let modal = matches!(v.mode, Mode::Prompt(_) | Mode::Confirm(_)) || question;
    let mut y = body.min.y;

    // ----- path line ---------------------------------------------------------------------
    let bar = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), sc(TOOL_H)));
    y += sc(TOOL_H);
    toolbar(v, host, ui, &p, bar, active, modal);

    // ----- filter bar ----------------------------------------------------------------------
    if v.filter.is_some() {
        let r = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), sc(FILTER_H)));
        y += sc(FILTER_H);
        filter_bar(v, ui, &p, r, block, active);
    }

    // ----- message about the last operation -----------------------------------------------
    if let Some(b) = v.banner().cloned() {
        let inner_w = body.width() - sc(44.0);
        let color = if b.error { ui::ERROR.c() } else { ui::TEXT.c() };
        let galley = p.layout_t(&b.text, font(12.5), color, inner_w.max(sc(40.0)));
        let h = galley.size().y + sc(10.0);
        let r = Rect::from_min_size(
            pos2(body.min.x + sc(6.0), y + sc(2.0)),
            vec2(body.width() - sc(12.0), h),
        );
        p.rect_filled(
            r,
            style::round(style::RADIUS_SM),
            if b.error {
                ui::NOTICE_ERROR.c()
            } else {
                ui::NOTICE.c()
            },
        );
        p.galley(pos2(r.min.x + sc(8.0), r.min.y + sc(5.0)), galley, color);
        let x = Rect::from_center_size(
            pos2(r.max.x - sc(12.0), r.min.y + sc(11.0)),
            vec2(sc(18.0), sc(18.0)),
        );
        if ui::icon_button(
            ui,
            &p,
            x,
            Id::unique(("dir-banner-x", block)),
            "xmark",
            &t::dir::banner_close(),
            false,
        ) && !modal
        {
            v.close_banner();
        }
        y += h + sc(4.0);
    }

    // ----- columns ---------------------------------------------------------------------------
    let status = Rect::from_min_max(pos2(body.min.x, body.max.y - sc(STATUS_H)), body.max);
    // Running transfers of this block above the status line.
    let strip_h =
        super::transfer_ui::strip_height(host).min((status.min.y - y - sc(HEAD_H)).max(0.0));
    let strip = Rect::from_min_max(
        pos2(body.min.x, status.min.y - strip_h),
        pos2(body.max.x, status.min.y),
    );
    let head = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), sc(HEAD_H)));
    y += sc(HEAD_H);
    let list = Rect::from_min_max(pos2(body.min.x, y), pos2(body.max.x, strip.min.y));
    v.list_rect = list;
    let cols = columns(
        list.width() - sc(12.0),
        v.model.has_permissions(),
        &v.widths,
    );
    let layout = ColumnLayout::new(list, cols, &v.widths);
    header_row(v, ui, &p, head, &layout, block, modal);

    // ----- the list --------------------------------------------------------------------------
    list_rows(v, host, ui, &p, list, &layout, active, modal);
    super::transfer_ui::paint_drop_hint(v, host, ui);
    if strip_h > 0.0 {
        super::transfer_ui::paint_strip(host, ui, &p, strip, modal);
    }

    // ----- status line -----------------------------------------------------------------------
    p.line_segment(
        [
            pos2(status.min.x, status.min.y),
            pos2(status.max.x, status.min.y),
        ],
        Stroke::new(1.0, ui::LINE),
    );
    let shown = v.model.len();
    let total = v.model.total();
    let mut segs = vec![if v.model.filter().is_empty() {
        t::dir::items(shown).resolve()
    } else {
        t::dir::items_filtered(shown, total).resolve()
    }];
    let hidden = total.saturating_sub(shown);
    if v.model.filter().is_empty() && hidden > 0 && !v.model.show_hidden {
        segs.push(t::dir::hidden(hidden).resolve());
    }
    let sel = v.model.selected_count();
    if sel > 0 {
        segs.insert(1, t::dir::selected(sel).resolve());
    }
    let mut wait = None;
    let loading = v.loading_text(now).map(|t| t.resolve()).unwrap_or_default();
    crate::view::status::paint(
        ui,
        &p,
        status,
        Id::unique(("dir-status", block)),
        sc(10.0),
        &segs,
        "  ·  ",
        &loading,
        false,
        font(12.0),
        font(12.0),
        ui::DIM.c(),
    );
    if v.loading_since.is_some() {
        wait = Some(std::time::Duration::from_millis(150));
    }

    // ----- questions -------------------------------------------------------------------------
    if question {
        super::transfer_ui::paint_question(host, ui, body);
    } else if modal {
        overlay(v, ui, body, block);
    }
    Painted { wait }
}

#[allow(clippy::too_many_arguments)]
fn toolbar(
    v: &mut DirView,
    host: &mut Host,
    ui: &egui::Ui,
    p: &egui::Painter,
    bar: Rect,
    active: bool,
    modal: bool,
) {
    let block = host.block;
    let cy = bar.center().y;
    let mut x = bar.min.x + sc(6.0);
    let nav = [
        ("arrow-left", t::dir::tip_back(), v.model.can_back(), 0),
        (
            "arrow-right",
            t::dir::tip_forward(),
            v.model.can_forward(),
            1,
        ),
        ("arrow-up", t::dir::tip_up(), true, 2),
    ];
    for (icon, tip, enabled, which) in nav {
        let r = Rect::from_center_size(
            pos2(x + sc(NAV_BTN) / 2.0, cy),
            vec2(sc(NAV_BTN), sc(NAV_BTN)),
        );
        x += sc(NAV_BTN) + sc(2.0);
        if !enabled {
            crate::icons::paint(p, icon, r.center(), sc(13.0), ui::MUTED.c());
            continue;
        }
        if ui::icon_button(
            ui,
            p,
            r,
            Id::unique(("dir-nav", block, which)),
            icon,
            &tip,
            false,
        ) && !modal
        {
            match which {
                0 => v.go_back(),
                1 => v.go_forward(),
                _ => v.up(),
            }
        }
    }
    // Buttons at the right: hidden files, filter, reload.
    let mut rx = bar.max.x - sc(6.0);
    let right = [
        (
            if v.model.show_hidden {
                "eye"
            } else {
                "eye-slash"
            },
            if v.model.show_hidden {
                t::dir::menu_hide_hidden()
            } else {
                t::dir::menu_show_hidden()
            },
            v.model.show_hidden,
            item::HIDDEN,
        ),
        (
            "filter",
            t::dir::tip_filter(),
            v.filter.is_some(),
            item::FILTER,
        ),
        ("rotate-right", t::dir::tip_reload(), false, item::RELOAD),
    ];
    for (icon, tip, on, it) in right {
        let r = Rect::from_center_size(
            pos2(rx - sc(NAV_BTN) / 2.0, cy),
            vec2(sc(NAV_BTN), sc(NAV_BTN)),
        );
        rx -= sc(NAV_BTN) + sc(2.0);
        if r.min.x < x + sc(60.0) {
            break;
        }
        if ui::icon_button(
            ui,
            p,
            r,
            Id::unique(("dir-tool", block, it)),
            icon,
            &tip,
            on,
        ) && !modal
        {
            if it == item::FILTER && v.filter.is_some() {
                v.close_filter();
            } else {
                v.run_item(host, it);
            }
        }
    }
    let field = Rect::from_min_max(
        pos2(x + sc(4.0), bar.min.y + sc(4.0)),
        pos2(rx - sc(2.0), bar.max.y - sc(4.0)),
    );
    if field.width() < sc(30.0) {
        return;
    }
    if let Mode::PathEdit { edit, scroll } = &mut v.mode {
        p.rect_filled(field, style::round(style::RADIUS_SM), ui::FIELD.c());
        p.rect_stroke(
            field,
            style::round(style::RADIUS_SM),
            Stroke::new(1.0, ui::FIELD_FOCUS),
            StrokeKind::Inside,
        );
        let inner = field.shrink2(vec2(sc(6.0), 0.0));
        let resp = ui.interact(
            field,
            Id::unique(("dir-path-field", block)),
            Sense::click_and_drag(),
        );
        crate::view::lineedit::context_menu(&resp, edit);
        crate::view::lineedit::mouse(ui, &resp, edit, p, &font(13.0), inner, *scroll);
        edit.paint(
            p,
            inner,
            &font(13.0),
            ui::TEXT.c(),
            ui::TEXT_SELECTION.c(),
            active.then(|| ui::TEXT.c()),
            scroll,
        );
        // A click anywhere else ends editing without going anywhere.
        // (Not while the field's right-click menu is open: its entries lie outside the field.)
        let outside = !egui::Popup::is_any_open(ui.ctx())
            && ui.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|pos| !field.contains(pos))
            });
        if outside {
            v.mode = Mode::List;
        }
        return;
    }
    // Breadcrumbs: a click on a part opens it, a click on the free area edits the path.
    let free = ui.interact(field, Id::unique(("dir-path-free", block)), Sense::CLICK);
    if free.hovered() && !modal {
        p.rect_stroke(
            field,
            style::round(style::RADIUS_SM),
            Stroke::new(1.0, ui::FIELD_BORDER),
            StrokeKind::Inside,
        );
    }
    if free.clicked() && !modal {
        v.start_path_edit();
    }
    let parts = crumbs(v.model.style(), v.model.path());
    let sep = "›";
    let sep_w = text_width(p, sep, &font(13.0)) + 8.0;
    let widths: Vec<f32> = parts
        .iter()
        .map(|c| text_width(p, &c.label, &font(13.0)) + 10.0)
        .collect();
    // Leave out leading parts that do not fit (shown as "…").
    let avail = field.width() - sc(8.0);
    let mut first = 0;
    let total = |from: usize| -> f32 {
        widths[from..].iter().sum::<f32>() + sep_w * (widths.len() - from).saturating_sub(1) as f32
    };
    while first + 1 < parts.len() && total(first) + sc(24.0) > avail {
        first += 1;
    }
    let fp = p.with_clip_rect(field.intersect(p.clip_rect()));
    let mut cx = field.min.x + sc(4.0);
    if first > 0 {
        fp.text_t(
            pos2(cx, cy),
            Align2::LEFT_CENTER,
            Text::data("…"),
            font(13.0),
            ui::DIM.c(),
        );
        cx += sc(16.0);
    }
    let last = parts.len().saturating_sub(1);
    let mut go: Option<String> = None;
    for (i, c) in parts.iter().enumerate().skip(first) {
        if i > first {
            fp.text_t(
                pos2(cx + sep_w / 2.0 - sc(4.0), cy),
                Align2::CENTER_CENTER,
                Text::data(sep),
                font(13.0),
                ui::MUTED.c(),
            );
            cx += sep_w;
        }
        let r = Rect::from_min_size(
            pos2(cx, field.min.y + sc(2.0)),
            vec2(widths[i], field.height() - sc(4.0)),
        );
        let resp = ui
            .interact(
                r.intersect(field),
                Id::unique(("dir-crumb", block, i)),
                Sense::CLICK,
            )
            .on_hover_t(Text::data(&c.path));
        if resp.hovered() && !modal {
            fp.rect_filled(r, style::round(style::RADIUS_SM), ui::HOVER.c());
        }
        fp.text_t(
            pos2(r.min.x + sc(5.0), cy),
            Align2::LEFT_CENTER,
            Text::data(&c.label),
            font(13.0),
            if i == last {
                ui::STRONG.c()
            } else {
                ui::TEXT.c()
            },
        );
        if resp.clicked() && !modal {
            go = Some(c.path.clone());
        }
        cx += widths[i];
    }
    if let Some(path) = go {
        v.navigate(&path);
    }
}

fn filter_bar(
    v: &mut DirView,
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    block: tangram_layout::BlockId,
    active: bool,
) {
    let cy = r.center().y;
    crate::icons::paint(
        p,
        "filter",
        pos2(r.min.x + sc(16.0), cy),
        sc(12.0),
        ui::DIM.c(),
    );
    let count = t::dir::filter_count(v.model.len(), v.model.total());
    let count_w = p
        .layout_no_wrap_t(&count, font(12.0), egui::Color32::WHITE)
        .size()
        .x
        + sc(12.0);
    let field = Rect::from_min_max(
        pos2(r.min.x + sc(30.0), r.min.y + sc(4.0)),
        pos2(r.max.x - count_w - sc(34.0), r.max.y - sc(4.0)),
    );
    p.text_t(
        pos2(field.max.x + sc(8.0), cy),
        Align2::LEFT_CENTER,
        &count,
        font(12.0),
        ui::DIM.c(),
    );
    let x = Rect::from_center_size(pos2(r.max.x - sc(16.0), cy), vec2(sc(20.0), sc(20.0)));
    if ui::icon_button(
        ui,
        p,
        x,
        Id::unique(("dir-filter-x", block)),
        "xmark",
        &t::dir::tip_filter_close(),
        false,
    ) {
        v.close_filter();
        return;
    }
    if field.width() < sc(30.0) {
        return;
    }
    let focused = v.filter_focus && matches!(v.mode, Mode::List);
    p.rect_filled(field, style::round(style::RADIUS_SM), ui::FIELD.c());
    p.rect_stroke(
        field,
        style::round(style::RADIUS_SM),
        Stroke::new(
            1.0,
            if focused {
                ui::FIELD_FOCUS
            } else {
                ui::FIELD_BORDER
            },
        ),
        StrokeKind::Inside,
    );
    let inner = field.shrink2(vec2(sc(6.0), 0.0));
    let resp = ui.interact(
        field,
        Id::unique(("dir-filter-field", block)),
        Sense::click_and_drag(),
    );
    let mut scroll = v.filter_scroll;
    if let Some(f) = &mut v.filter {
        if crate::view::lineedit::context_menu(&resp, f) {
            let t = f.text().to_owned();
            v.model.set_filter(&t);
        }
        if crate::view::lineedit::mouse(ui, &resp, f, p, &font(13.0), inner, scroll) {
            v.filter_focus = true;
        }
        if f.text().is_empty() && !focused {
            p.text_t(
                pos2(inner.min.x + sc(2.0), cy),
                Align2::LEFT_CENTER,
                t::dir::filter_hint(),
                font(13.0),
                ui::MUTED.c(),
            );
        }
        f.paint(
            p,
            inner,
            &font(13.0),
            ui::TEXT.c(),
            ui::TEXT_SELECTION.c(),
            (focused && active).then(|| ui::TEXT.c()),
            &mut scroll,
        );
    }
    v.filter_scroll = scroll;
}

/// X ranges of the columns of a list.
struct ColumnLayout {
    name: (f32, f32),
    /// size, modified, kind, rights
    cols: [Option<(f32, f32)>; 4],
}

impl ColumnLayout {
    fn new(list: Rect, on: [bool; 4], ov: &ColWidths) -> Self {
        let widths = ov.scaled();
        let mut right = list.max.x - sc(10.0);
        let mut cols = [None; 4];
        for i in (0..4).rev() {
            if on[i] {
                cols[i] = Some((right - widths[i], right));
                right -= widths[i];
            }
        }
        Self {
            name: (list.min.x + sc(8.0), right - sc(8.0)),
            cols,
        }
    }
}

fn header_row(
    v: &mut DirView,
    ui: &egui::Ui,
    p: &egui::Painter,
    head: Rect,
    layout: &ColumnLayout,
    block: tangram_layout::BlockId,
    modal: bool,
) {
    p.line_segment(
        [
            pos2(head.min.x, head.max.y - 0.5),
            pos2(head.max.x, head.max.y - 0.5),
        ],
        Stroke::new(1.0, ui::LINE),
    );
    let mut heads = vec![(t::dir::col_name(), DirSort::Name, layout.name, false)];
    let keys = [
        (t::dir::col_size(), Some(DirSort::Size), true),
        (t::dir::col_modified(), Some(DirSort::Modified), false),
        (t::dir::col_type(), Some(DirSort::Kind), false),
        (t::dir::col_permissions(), None, false),
    ];
    for (i, (label, key, right)) in keys.into_iter().enumerate() {
        if let Some(range) = layout.cols[i] {
            // Rights are not sortable: the name column sorts instead (never clicked).
            heads.push((label.clone(), key.unwrap_or(DirSort::Name), range, right));
            if key.is_none() {
                // Painted but not clickable.
                let cy = head.center().y;
                p.text_t(
                    pos2(range.0 + sc(4.0), cy),
                    Align2::LEFT_CENTER,
                    &label,
                    font(12.0),
                    ui::DIM.c(),
                );
                heads.pop();
            }
        }
    }
    let cy = head.center().y;
    for (i, (label, key, (x0, x1), right)) in heads.into_iter().enumerate() {
        let r = Rect::from_min_max(pos2(x0 - sc(4.0), head.min.y), pos2(x1, head.max.y));
        let resp = ui.interact(r, Id::unique(("dir-head", block, i)), Sense::CLICK);
        if resp.hovered() && !modal {
            p.rect_filled(
                r.shrink(sc(2.0)),
                style::round(style::RADIUS_SM),
                ui::HOVER.c(),
            );
        }
        let active = v.model.sort == key;
        let color = if active { ui::STRONG.c() } else { ui::DIM.c() };
        let tw = p
            .layout_no_wrap_t(&label, font(12.0), egui::Color32::WHITE)
            .size()
            .x;
        let tx = if right { x1 - tw - sc(18.0) } else { x0 + 4.0 };
        p.text_t(pos2(tx, cy), Align2::LEFT_CENTER, &label, font(12.0), color);
        if active {
            let icon = if v.model.descending {
                "caret-down"
            } else {
                "caret-up"
            };
            crate::icons::paint(p, icon, pos2(tx + tw + sc(9.0), cy), sc(10.0), color);
        }
        if resp.clicked() && !modal {
            super::sort_column(&mut v.model, key);
        }
    }
    // The column edges lie on top of the header cells. Dragging the left edge of a column to the left
    // widens it; the name column gives up the room.
    let z = crate::view::zscale::get();
    let name_room = (layout.name.1 - layout.name.0) / z - (NAME_KEEP - 14.0);
    let mut change: Option<(usize, Option<f32>)> = None;
    for (i, range) in layout.cols.iter().enumerate() {
        let Some((x0, _)) = range else { continue };
        let act =
            crate::view::colresize::edge(ui, Id::unique(("dir-edge", block, i)), *x0, head, !modal);
        if act.reset {
            change = Some((i, None));
        } else if act.delta != 0.0 {
            let w = crate::view::colresize::resized(v.widths.std(i), -act.delta / z, name_room);
            change = Some((i, Some(w)));
        }
    }
    match change {
        Some((i, Some(w))) => v.widths.set(i, w),
        Some((i, None)) => v.widths.reset(i),
        None => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn list_rows(
    v: &mut DirView,
    host: &mut Host,
    ui: &egui::Ui,
    p: &egui::Painter,
    list: Rect,
    layout: &ColumnLayout,
    active: bool,
    modal: bool,
) {
    let block = host.block;
    let lp = p.with_clip_rect(list.intersect(p.clip_rect()));
    let n = v.model.len();
    let total_h = n as f32 * sc(ROW_H);
    let max_scroll = (total_h - list.height()).max(0.0);
    v.page_rows = ((list.height() / sc(ROW_H)).floor() as usize).max(1);
    // The free area (below and between rows): click clears the selection, right click opens
    // the menu of the folder. Registered first so that the rows lie on top.
    let free = ui.interact(list, Id::unique(("dir-list", block)), Sense::CLICK);
    if !modal {
        if free.clicked() {
            v.model.clear_selection();
            v.filter_focus = false;
        }
        if free.secondary_clicked() {
            v.model.clear_selection();
            let rows = v.context_rows(block, false);
            host.act(ViewAction::Menu {
                rows,
                at: pointer_menu(ui),
            });
        }
        let d = crate::inputs::view_wheel(ui, list).y;
        if d != 0.0 {
            v.scroll -= d;
        }
    }
    if v.model.reveal {
        v.model.reveal = false;
        if let Some(r) = v.model.cursor_row() {
            let top = r as f32 * sc(ROW_H);
            if top < v.scroll {
                v.scroll = top;
            } else if top + sc(ROW_H) > v.scroll + list.height() {
                v.scroll = top + sc(ROW_H) - list.height();
            }
        }
    }
    v.scroll = v.scroll.clamp(0.0, max_scroll);

    if n == 0 {
        let (text, color) = if let Some(e) = v.error() {
            (e.clone(), ui::ERROR.c())
        } else if v.loading_since.is_some() {
            (t::dir::loading(), ui::DIM.c())
        } else if !v.model.filter().is_empty() {
            (t::dir::empty_no_match(), ui::DIM.c())
        } else if v.model.total() > 0 {
            (t::dir::empty_only_hidden(), ui::DIM.c())
        } else {
            (t::dir::empty(), ui::DIM.c())
        };
        let galley = lp.layout_t(&text, font(13.0), color, (list.width() - 24.0).max(40.0));
        lp.galley(list.min + vec2(sc(12.0), sc(12.0)), galley, color);
        return;
    }

    let mods = ui.input(|i| i.modifiers);
    let first = (v.scroll / sc(ROW_H)).floor() as usize;
    let cursor = v.model.cursor_row();
    let mut open: Option<usize> = None;
    let mut menu = false;
    let mut drag_from: Option<(usize, Pos2)> = None;
    for i in first..n.min(first + v.page_rows + 2) {
        let Some(row) = v.model.row(i) else {
            break;
        };
        let r = Rect::from_min_size(
            pos2(
                list.min.x + sc(4.0),
                list.min.y + i as f32 * sc(ROW_H) - v.scroll,
            ),
            vec2(list.width() - sc(12.0), sc(ROW_H)),
        );
        let resp = ui.interact(
            r.intersect(list),
            Id::unique(("dir-row", block, i)),
            if modal {
                Sense::hover()
            } else {
                Sense::click_and_drag()
            },
        );
        let selected = v.model.is_selected(&row.entry.name);
        if selected {
            lp.rect_filled(r, style::round(style::RADIUS_SM), ui::SELECTED.c());
        } else if resp.hovered() && !modal {
            lp.rect_filled(r, style::round(style::RADIUS_SM), ui::HOVER.c());
        }
        if cursor == Some(i) && active && !v.filter_focus {
            lp.rect_stroke(
                r,
                style::round(style::RADIUS_SM),
                Stroke::new(1.0, ui::ACCENT),
                StrokeKind::Inside,
            );
        }
        let cy = r.center().y;
        let e = &row.entry;
        let dim = e.hidden;
        let text_color = if dim {
            ui::dim_on(selected)
        } else {
            ui::TEXT.c()
        };
        let icon_color = if e.is_dir_like() {
            // On the tinted selected row the readable accent text colour is used.
            if selected {
                ui::ACCENT_TEXT.c()
            } else {
                crate::style::accent_icon()
            }
        } else {
            ui::dim_on(selected)
        };
        crate::icons::paint(
            &lp,
            super::format::icon_of(e),
            pos2(layout.name.0 + sc(8.0), cy),
            sc(13.0),
            icon_color,
        );
        let name_clip = Rect::from_min_max(
            pos2(layout.name.0 + sc(20.0), r.min.y),
            pos2(layout.name.1, r.max.y),
        );
        let hover_x = if resp.hovered() && !modal {
            ui.input(|i| i.pointer.hover_pos()).map(|pos| pos.x)
        } else {
            None
        };
        let mut tip: Option<Text> = None;
        let over = |x0: f32, x1: f32| hover_x.is_some_and(|hx| hx >= x0 && hx < x1);
        if over(layout.name.0, layout.name.1) {
            let avail = name_clip.max.x - (name_clip.min.x + sc(4.0));
            if crate::view::colresize::is_cut(text_width(p, &e.name, &font(13.0)), avail) {
                tip = Some(Text::data(e.name.clone()));
            }
        }
        lp.with_clip_rect(name_clip.intersect(list)).text_t(
            pos2(name_clip.min.x + sc(4.0), cy),
            Align2::LEFT_CENTER,
            Text::data(&e.name),
            font(13.0),
            text_color,
        );
        let cells = [
            (&row.size, true),
            (&row.modified, false),
            (&row.kind, false),
        ];
        for (k, (text, right)) in cells.into_iter().enumerate() {
            if let Some((x0, x1)) = layout.cols[k] {
                let clip = Rect::from_min_max(pos2(x0, r.min.y), pos2(x1, r.max.y)).intersect(list);
                let (pos, align) = if right {
                    (pos2(x1 - sc(18.0), cy), Align2::RIGHT_CENTER)
                } else {
                    (pos2(x0 + sc(4.0), cy), Align2::LEFT_CENTER)
                };
                if over(x0, x1) {
                    let avail = if right {
                        x1 - sc(18.0) - x0
                    } else {
                        x1 - (x0 + sc(4.0))
                    };
                    if crate::view::colresize::is_cut(
                        text_width(p, &text.resolve(), &font(12.5)),
                        avail,
                    ) {
                        tip = Some(text.clone());
                    }
                }
                lp.with_clip_rect(clip)
                    .text_t(pos, align, text, font(12.5), ui::dim_on(selected));
            }
        }
        if let (Some((x0, x1)), Some(perm)) = (layout.cols[3], e.permissions.as_ref()) {
            let clip = Rect::from_min_max(pos2(x0, r.min.y), pos2(x1, r.max.y)).intersect(list);
            lp.with_clip_rect(clip).text_t(
                pos2(x0 + sc(4.0), cy),
                Align2::LEFT_CENTER,
                Text::data(&perm.text),
                mono(12.0),
                ui::dim_on(selected),
            );
        }
        if let (Some((x0, x1)), Some(perm)) = (layout.cols[3], e.permissions.as_ref())
            && over(x0, x1)
            && crate::view::colresize::is_cut(
                text_width(p, &perm.text, &mono(12.0)),
                x1 - (x0 + sc(4.0)),
            )
        {
            tip = Some(Text::data(perm.text.clone()));
        }
        if let Some(t) = tip {
            resp.clone().on_hover_t(t);
        }
        if modal {
            continue;
        }
        // Dragging entries copies them into another directory block.
        if resp.drag_started()
            && drag_from.is_none()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            drag_from = Some((i, pos));
        }
        if resp.clicked() {
            v.filter_focus = false;
            v.model.click(i, mods.ctrl, mods.shift);
        }
        if resp.double_clicked() {
            open = Some(i);
        }
        if resp.secondary_clicked() {
            if !selected {
                v.model.click(i, false, false);
            }
            menu = true;
        }
    }
    if let Some(i) = open
        && let Some(e) = v.model.row(i).map(|r| r.entry.clone())
    {
        v.open_entry(host, &e);
    }
    if let Some((i, pos)) = drag_from
        && host.app.drag.is_none()
    {
        v.start_drag(host, i, pos);
    }
    if menu {
        let rows = v.context_rows(block, true);
        host.act(ViewAction::Menu {
            rows,
            at: pointer_menu(ui),
        });
    }

    // Scroll bar (drag the thumb or click into the track).
    if total_h > list.height() {
        let track = Rect::from_min_max(
            pos2(list.max.x - sc(7.0), list.min.y + sc(2.0)),
            pos2(list.max.x - sc(2.0), list.max.y - sc(2.0)),
        );
        let th = (track.height() * list.height() / total_h).max(sc(18.0));
        let ty = track.min.y + (track.height() - th) * v.scroll / max_scroll.max(1.0);
        let resp = ui.interact(
            track.expand2(vec2(sc(3.0), 0.0)),
            Id::unique(("dir-scroll", block)),
            Sense::click_and_drag(),
        );
        if (resp.dragged() || resp.clicked())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let t =
                ((pos.y - track.min.y - th / 2.0) / (track.height() - th).max(1.0)).clamp(0.0, 1.0);
            v.scroll = t * max_scroll;
        }
        lp.rect_filled(
            Rect::from_min_size(pos2(track.min.x, ty), vec2(track.width(), th)),
            2.5,
            ui::SCROLLBAR.c(),
        );
    }
}

/// Text lines of a question with their colour.
type Lines = Vec<(Text, egui::Color32)>;
/// Buttons of a question: label, dangerous.
type Buttons = Vec<(Text, bool)>;

/// The hints of the name prompt: Enter creates or renames, Esc cancels (what `LineEdit::key` answers with
/// `Submit` and `Cancel`; see the test).
fn prompt_hints(ok: &Text, cancel: &Text) -> Vec<crate::dialog_keys::KeyHint> {
    vec![
        crate::dialog_keys::KeyHint::new(egui::Key::Enter, ok.clone()),
        crate::dialog_keys::KeyHint::new(egui::Key::Escape, cancel.clone()),
    ]
}

/// The name prompt or the delete question over the list.
fn overlay(v: &mut DirView, ui: &egui::Ui, body: Rect, block: tangram_layout::BlockId) {
    let p = ui.painter_at(body);
    // Covers the block: clicks next to the question do nothing.
    let _cover = ui.interact(body, Id::unique(("dir-cover", block)), Sense::CLICK);
    p.rect_filled(
        body,
        style::round_bottom(style::RADIUS),
        crate::palette::Tok(crate::palette::AppColor::DimOverlay).c(),
    );
    let w = (body.width() - sc(24.0)).clamp(sc(160.0), sc(440.0));
    let inner_w = w - sc(32.0);
    // Contents: title, text lines (colour), optional field, buttons.
    let (title, lines, field, buttons): (Text, Lines, bool, Buttons) = match &v.mode {
        Mode::Prompt(pr) => {
            let (t, ok) = match &pr.kind {
                PromptKind::NewDir => (t::dir::prompt_new_folder(), t::dir::prompt_create()),
                PromptKind::NewFile => (t::dir::prompt_new_file(), t::dir::prompt_create()),
                PromptKind::Rename { .. } => (t::dir::prompt_rename(), t::dir::prompt_rename_ok()),
            };
            let lines = pr
                .error
                .iter()
                .map(|e| (e.clone(), ui::ERROR.c()))
                .collect();
            (t, lines, true, vec![(ok, false), (t::dir::cancel(), false)])
        }
        Mode::Confirm(c) => match &c.kind {
            ConfirmKind::Trash(entries) => {
                let posix = v.model.style() == tangram_fs::PathStyle::Posix;
                (
                    if posix {
                        t::dir::confirm_trash_title_posix()
                    } else {
                        t::dir::confirm_trash_title()
                    },
                    std::iter::once((names_text(entries), ui::TEXT.c()))
                        .chain(
                            crate::run_as_ui::trash_note(
                                v.src.source().run_as(),
                                v.src.host().unwrap_or_default(),
                            )
                            .map(|note| (note, ui::WARN.c())),
                        )
                        .collect(),
                    false,
                    vec![
                        (
                            if posix {
                                t::dir::confirm_trash_ok_posix()
                            } else {
                                t::dir::confirm_trash_ok()
                            },
                            false,
                        ),
                        (t::dir::cancel(), false),
                    ],
                )
            }
            ConfirmKind::Delete { entries, reason } => (
                t::dir::confirm_delete_title(),
                vec![
                    (reason.clone(), ui::WARN.c()),
                    (t::dir::confirm_delete_warning(), ui::ERROR.c()),
                    (names_text(entries), ui::TEXT.c()),
                ],
                false,
                vec![
                    (t::dir::confirm_delete_ok(), true),
                    (t::dir::cancel(), false),
                ],
            ),
        },
        _ => return,
    };
    let galleys: Vec<_> = lines
        .into_iter()
        .map(|(text, c)| (p.layout_t(&text, font(13.0), c, inner_w), c))
        .collect();
    let text_h: f32 = galleys.iter().map(|(g, _)| g.size().y + sc(6.0)).sum();
    // The keys of the question, from the table its key handling reads (`DirView::key`).
    let hints = match &v.mode {
        Mode::Confirm(c) => crate::dialog_keys::two_hints(&buttons[0].0, &buttons[1].0, c.focus),
        _ => prompt_hints(&buttons[0].0, &buttons[1].0),
    };
    let hint = crate::dialog_keys::layout(&p, &hints, ui::DIM.c(), inner_w);
    let hint_h = hint.as_ref().map_or(0.0, |h| h.size().y + sc(6.0));
    let h = sc(16.0 + 24.0 + 46.0) + text_h + hint_h + if field { sc(38.0) } else { 0.0 };
    let rect = Rect::from_center_size(body.center(), vec2(w, h.min(body.height() - sc(8.0))));
    let shape = style::round(style::RADIUS);
    p.add(
        egui::epaint::Shadow {
            offset: [0, 4],
            blur: 18,
            spread: 2,
            color: crate::palette::Tok(crate::palette::AppColor::Shadow).c(),
        }
        .as_shape(rect, shape),
    );
    p.rect_filled(rect, shape, ui::PANEL.c());
    p.rect_stroke(
        rect,
        shape,
        Stroke::new(1.0, ui::PANEL_BORDER),
        StrokeKind::Inside,
    );
    let pp = p.with_clip_rect(rect);
    let mut y = rect.min.y + sc(16.0);
    pp.text_t(
        pos2(rect.min.x + sc(16.0), y + sc(8.0)),
        Align2::LEFT_CENTER,
        &title,
        font(14.5),
        ui::STRONG.c(),
    );
    y += sc(26.0);
    if field && let Mode::Prompt(pr) = &mut v.mode {
        let f = Rect::from_min_size(pos2(rect.min.x + sc(16.0), y), vec2(inner_w, sc(28.0)));
        pp.rect_filled(f, style::round(style::RADIUS_SM), ui::FIELD.c());
        pp.rect_stroke(
            f,
            style::round(style::RADIUS_SM),
            Stroke::new(1.0, ui::FIELD_FOCUS),
            StrokeKind::Inside,
        );
        let inner = f.shrink2(vec2(sc(6.0), 0.0));
        let resp = ui.interact(
            f,
            Id::unique(("dir-prompt-field", block)),
            Sense::click_and_drag(),
        );
        crate::view::lineedit::context_menu(&resp, &mut pr.edit);
        crate::view::lineedit::mouse(ui, &resp, &mut pr.edit, &pp, &font(13.0), inner, pr.scroll);
        let mut scroll = pr.scroll;
        pr.edit.paint(
            &pp,
            inner,
            &font(13.0),
            ui::TEXT.c(),
            ui::TEXT_SELECTION.c(),
            Some(ui::TEXT.c()),
            &mut scroll,
        );
        pr.scroll = scroll;
        y += sc(38.0);
    }
    for (g, c) in galleys {
        let gh = g.size().y;
        pp.galley(pos2(rect.min.x + sc(16.0), y), g, c);
        y += gh + sc(6.0);
    }
    if let Some(h) = hint {
        pp.galley(pos2(rect.min.x + sc(16.0), y), h, ui::DIM.c());
    }
    // Buttons right-aligned at the bottom.
    let focus = match &v.mode {
        Mode::Confirm(c) => Some(c.focus),
        _ => None,
    };
    let by = rect.max.y - sc(16.0 + 28.0);
    let mut bx = rect.max.x - sc(16.0);
    let mut clicked: Option<usize> = None;
    for (i, (label, danger)) in buttons.iter().enumerate().rev() {
        let bw = ui::button_width(&pp, label).max(sc(90.0));
        let r = Rect::from_min_size(pos2(bx - bw, by), vec2(bw, sc(28.0)));
        bx -= bw + sc(8.0);
        if ui::button(
            ui,
            &pp,
            r,
            Id::unique(("dir-q-btn", block, i)),
            label,
            *danger,
            focus == Some(i),
            true,
        ) {
            clicked = Some(i);
        }
    }
    match clicked {
        Some(0) => match v.mode {
            Mode::Prompt(_) => v.submit_prompt(),
            _ => v.confirm_yes(),
        },
        Some(_) => v.mode = Mode::List,
        None => {}
    }
}

/// "“a.txt”" or "3 items: a, b, c" (at most five names).
fn names_text(entries: &[super::Entry]) -> Text {
    match entries {
        [one] => t::dir::quoted(one.name.as_str()),
        many => {
            let names: Vec<&str> = many.iter().take(5).map(|e| e.name.as_str()).collect();
            let names = names.join(", ");
            match many.len().saturating_sub(5) {
                0 => t::dir::names_many(many.len(), names),
                more => t::dir::names_many_more(more, many.len(), names),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_prompt_hints_are_what_the_line_edit_answers() {
        use crate::view::lineedit::{EditOutcome, LineEdit};
        let hints = prompt_hints(&Text::data("Create"), &Text::data("Cancel"));
        let line = crate::dialog_keys::line(&hints)
            .expect("hints")
            .resolve_in(tangram_i18n::Lang::En);
        assert_eq!(line, "Enter: Create · Esc: Cancel");
        let mut edit = LineEdit::new("name");
        assert_eq!(
            edit.key(egui::Key::Enter, egui::Modifiers::NONE),
            EditOutcome::Submit
        );
        assert_eq!(
            edit.key(egui::Key::Escape, egui::Modifiers::NONE),
            EditOutcome::Cancel
        );
    }

    #[cfg(windows)]
    #[test]
    fn crumbs_of_windows_paths() {
        let c = crumbs(PathStyle::Windows, "C:\\Users\\anna");
        let labels: Vec<&str> = c.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["C:", "Users", "anna"]);
        assert_eq!(c[0].path, "C:\\");
        assert_eq!(c[1].path, "C:\\Users");
        assert_eq!(c[2].path, "C:\\Users\\anna");
        let u = crumbs(PathStyle::Windows, "\\\\server\\share\\dir");
        assert_eq!(u[0].label, "\\\\server\\share");
        assert_eq!(u[0].path, "\\\\server\\share\\");
        assert_eq!(u[1].path, "\\\\server\\share\\dir");
        assert_eq!(crumbs(PathStyle::Windows, "C:\\").len(), 1);
    }

    #[test]
    fn crumbs_of_posix_paths() {
        let c = crumbs(PathStyle::Posix, "/home/x");
        let labels: Vec<&str> = c.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["/", "home", "x"]);
        assert_eq!(c[2].path, "/home/x");
    }

    #[test]
    fn crumbs_of_posix_paths_on_any_host() {
        let c = crumbs(PathStyle::Posix, "/");
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].label.as_str(), c[0].path.as_str()), ("/", "/"));
        let c = crumbs(PathStyle::Posix, "/var/log/a\\b");
        let labels: Vec<&str> = c.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["/", "var", "log", "a\\b"]);
        assert_eq!(c[2].path, "/var/log");
        assert_eq!(c[3].path, "/var/log/a\\b");
    }

    #[test]
    fn narrow_lists_drop_columns() {
        let ov = ColWidths::default();
        assert_eq!(columns(800.0, false, &ov), [true, true, true, false]);
        assert_eq!(columns(800.0, true, &ov), [true, true, true, true]);
        assert_eq!(columns(420.0, false, &ov), [true, true, false, false]);
        assert_eq!(columns(300.0, false, &ov), [true, false, false, false]);
        assert_eq!(columns(150.0, false, &ov), [false, false, false, false]);
    }

    #[test]
    fn dragged_widths_change_the_layout() {
        let mut ov = ColWidths::default();
        ov.set(1, 300.0);
        // The wide modified column pushes kind out of an 800 wide list.
        assert_eq!(columns(560.0, false, &ov), [true, true, false, false]);
        let list = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 100.0));
        let l = ColumnLayout::new(list, [true, true, true, false], &ov);
        let m = l.cols[1].map(|(a, b)| b - a);
        assert_eq!(m, Some(300.0));
        ov.reset(1);
        assert_eq!(ov, ColWidths::default());
        let l = ColumnLayout::new(list, [true, true, true, false], &ov);
        assert_eq!(l.cols[1].map(|(a, b)| b - a), Some(COL_MODIFIED));
    }

    #[test]
    fn names_for_questions() {
        let e = |n: &str| super::super::Entry {
            name: n.into(),
            path: n.into(),
            kind: tangram_fs::EntryKind::File,
            size: 0,
            modified: None,
            hidden: false,
            read_only: false,
            link_target: None,
            target_is_dir: false,
            permissions: None,
        };
        let de = |t: Text| t.resolve_in(tangram_i18n::Lang::De);
        assert_eq!(de(names_text(&[e("a.txt")])), "„a.txt“");
        assert_eq!(
            names_text(&[e("a.txt")]).resolve_in(tangram_i18n::Lang::En),
            "“a.txt”"
        );
        let many: Vec<_> = (0..7).map(|i| e(&format!("f{i}"))).collect();
        assert_eq!(
            de(names_text(&many)),
            "7 Elemente: f0, f1, f2, f3, f4 und 2 weitere"
        );
        assert_eq!(
            names_text(&many).resolve_in(tangram_i18n::Lang::En),
            "7 items: f0, f1, f2, f3, f4 and 2 more"
        );
    }
}
