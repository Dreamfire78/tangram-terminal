//! Drawing and mouse of the process list: toolbar, search bar, message, column heads, the
//! rows (only the visible ones), status line and the question before terminating.

use eframe::egui::{self, Align2, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::ProcSort;

use super::{Ask, ProcView};
use crate::style;
use crate::tiles::BlockGeom;
use crate::view::lineedit::text_width;
use crate::view::sys::format;
use crate::view::ui::{self, font};
use crate::view::zscale::sc;
use crate::view::{Host, ViewAction};

const TOOL_H: f32 = 32.0;
const FILTER_H: f32 = 30.0;
const HEAD_H: f32 = 24.0;
pub(super) const ROW_H: f32 = 22.0;
const STATUS_H: f32 = 22.0;
const INDENT: f32 = 14.0;

/// A column of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Col {
    Name,
    Command,
    Pid,
    Cpu,
    Memory,
    User,
    Started,
    Threads,
    Parent,
}

impl Col {
    fn label(self) -> Text {
        match self {
            Col::Name => t::sys::col_name(),
            Col::Command => t::sys::col_command(),
            Col::Pid => t::sys::col_pid(),
            Col::Cpu => t::sys::col_cpu(),
            Col::Memory => t::sys::col_memory(),
            Col::User => t::sys::col_user(),
            Col::Started => t::sys::col_started(),
            Col::Threads => t::sys::col_threads(),
            Col::Parent => t::sys::col_parent(),
        }
    }

    pub fn sort(self) -> ProcSort {
        match self {
            Col::Name => ProcSort::Name,
            Col::Command => ProcSort::Command,
            Col::Pid => ProcSort::Pid,
            Col::Cpu => ProcSort::Cpu,
            Col::Memory => ProcSort::Memory,
            Col::User => ProcSort::User,
            Col::Started => ProcSort::Started,
            Col::Threads => ProcSort::Threads,
            Col::Parent => ProcSort::Parent,
        }
    }

    /// Fixed width; `None`: takes the rest.
    fn width(self) -> Option<f32> {
        match self {
            Col::Name | Col::Command => None,
            Col::Pid | Col::Threads | Col::Parent => Some(64.0),
            Col::Cpu => Some(66.0),
            Col::Memory => Some(86.0),
            Col::User => Some(130.0),
            Col::Started => Some(126.0),
        }
    }

    fn right(self) -> bool {
        matches!(
            self,
            Col::Pid | Col::Cpu | Col::Memory | Col::Threads | Col::Parent
        )
    }
}

const NAME_MIN: f32 = 150.0;
/// Narrowest name column when only CPU and memory are left next to it.
const NAME_FLOOR: f32 = 56.0;
const COMMAND_MIN: f32 = 140.0;

/// Column widths the user set by dragging (unzoomed points); a column without an entry has its standard
/// width. They are not stored: they last as long as the block.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ColWidths([Option<f32>; 9]);

impl ColWidths {
    fn get(&self, c: Col) -> Option<f32> {
        self.0[c as usize]
    }

    fn set(&mut self, c: Col, w: f32) {
        self.0[c as usize] = Some(w);
    }

    fn reset(&mut self, c: Col) {
        self.0[c as usize] = None;
    }
}

/// The columns that fit into `width` with their x range (from 0): columns are dropped from
/// the right end of the list of details first, the name always stays. `width` and the result are in
/// zoomed points; `ov` is in unzoomed points.
pub(super) fn columns(detailed: bool, width: f32, ov: &ColWidths) -> Vec<(Col, f32, f32)> {
    let z = crate::view::zscale::get();
    let mut cols = if detailed {
        vec![
            Col::Name,
            Col::Command,
            Col::Pid,
            Col::Cpu,
            Col::Memory,
            Col::User,
            Col::Started,
            Col::Threads,
            Col::Parent,
        ]
    } else {
        vec![Col::Name, Col::Pid, Col::Cpu, Col::Memory, Col::User]
    };
    let drop_order = [
        Col::Parent,
        Col::Threads,
        Col::Started,
        Col::User,
        Col::Command,
        Col::Pid,
        Col::Memory,
        Col::Cpu,
    ];
    // Width of a fixed column: the dragged one or the standard.
    let fixed = |c: Col| c.width().map(|d| ov.get(c).unwrap_or(d) * z);
    let need = |cols: &[Col]| -> f32 {
        // With only the numbers left the name may shrink (and is cut with "…"): the numbers are what
        // the list is for.
        let name_min = if cols
            .iter()
            .any(|c| !matches!(c, Col::Name | Col::Cpu | Col::Memory))
        {
            NAME_MIN
        } else {
            NAME_FLOOR
        };
        cols.iter().filter_map(|c| fixed(*c)).sum::<f32>()
            + name_min * z
            + if cols.contains(&Col::Command) {
                COMMAND_MIN * z
            } else {
                0.0
            }
    };
    for d in drop_order {
        if need(&cols) <= width {
            break;
        }
        cols.retain(|c| *c != d);
    }
    let fixed_sum: f32 = cols.iter().filter_map(|c| fixed(*c)).sum();
    let rest = (width - fixed_sum).max(0.0);
    let name_w = if cols.contains(&Col::Command) {
        // The name column of the detailed view can be dragged; the command takes the rest.
        let w = ov
            .get(Col::Name)
            .map_or(rest * 0.38, |w| w * z)
            .min(rest - COMMAND_MIN * z);
        w.max(NAME_MIN * z).min(rest)
    } else {
        rest
    };
    let mut x = 0.0;
    let mut out = Vec::with_capacity(cols.len());
    for c in cols {
        let w = match c {
            Col::Name => name_w,
            Col::Command => rest - name_w,
            _ => fixed(c).unwrap_or(0.0),
        };
        out.push((c, x, x + w));
        x += w;
    }
    out
}

/// Which column an edge drag changes and in which direction: the column left of the edge when it has
/// a settable width, else the one right of it (dragged to the left it grows).
fn edge_target(detailed: bool, left: Col, right: Col) -> (Col, f32) {
    if left.width().is_some() || (detailed && left == Col::Name && right == Col::Command) {
        (left, 1.0)
    } else {
        (right, -1.0)
    }
}

/// Current width of `col` in unzoomed points.
fn base_width(col: Col, cols: &[(Col, f32, f32)], z: f32) -> f32 {
    cols.iter()
        .find(|(c, _, _)| *c == col)
        .map_or(0.0, |(_, x0, x1)| (x1 - x0) / z)
}

/// Unzoomed room the flexible columns can give to the dragged one.
fn slack(cols: &[(Col, f32, f32)], z: f32) -> f32 {
    let flex: f32 = cols
        .iter()
        .filter(|(c, _, _)| c.width().is_none())
        .map(|(_, x0, x1)| (x1 - x0) / z)
        .sum();
    let min = NAME_MIN
        + if cols.iter().any(|(c, _, _)| *c == Col::Command) {
            COMMAND_MIN
        } else {
            0.0
        };
    flex - min
}

/// Where a context menu opened by keyboard appears: below the selected row.
pub(super) fn cursor_menu_anchor(v: &ProcView) -> Option<Rect> {
    let _z = crate::view::zscale::Scope::new(v.zoom);
    let list = v.list_rect;
    if !list.is_positive() {
        return None;
    }
    let row = v.model.selected_row().unwrap_or(0) as f32;
    let y = (list.min.y + (row + 1.0) * sc(ROW_H) - v.scroll).clamp(list.min.y, list.max.y);
    Some(Rect::from_min_size(
        pos2(list.min.x + sc(40.0), y),
        Vec2::ZERO,
    ))
}

fn pointer_menu(ui: &egui::Ui) -> Rect {
    let pos = ui.input(|i| i.pointer.interact_pos()).unwrap_or(Pos2::ZERO);
    Rect::from_min_size(pos, Vec2::ZERO)
}

pub(super) fn paint(v: &mut ProcView, host: &mut Host, ui: &egui::Ui, g: &BlockGeom, active: bool) {
    let _z = crate::view::zscale::Scope::new(v.zoom);
    let body = g.body;
    let block = host.block;
    let p = ui.painter_at(body);
    p.rect_filled(
        body,
        style::round_bottom(style::RADIUS),
        crate::glass::bg(ui::BG.c()),
    );
    let modal = v.ask.is_some();
    let mut y = body.min.y;

    let bar = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), TOOL_H));
    y += TOOL_H;
    toolbar(v, ui, &p, bar, block, modal);

    if v.filter.is_some() {
        let r = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), sc(FILTER_H)));
        y += sc(FILTER_H);
        filter_bar(v, ui, &p, r, block, active, modal);
    }

    if let Some(b) = v.banner.clone() {
        let color = if b.error { ui::ERROR.c() } else { ui::TEXT.c() };
        let galley = p.layout_t(
            &b.text,
            font(12.5),
            color,
            (body.width() - sc(44.0)).max(sc(40.0)),
        );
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
            Id::unique(("proc-banner-x", block)),
            "xmark",
            &t::sys::banner_close(),
            false,
        ) && !modal
        {
            v.banner = None;
        }
        y += h + sc(4.0);
    }

    let status = Rect::from_min_max(pos2(body.min.x, body.max.y - sc(STATUS_H)), body.max);
    let head = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), sc(HEAD_H)));
    y += sc(HEAD_H);
    let list = Rect::from_min_max(pos2(body.min.x, y), pos2(body.max.x, status.min.y));
    v.list_rect = list;
    let cols = columns(v.detailed, (list.width() - sc(12.0)).max(0.0), &v.widths);
    let origin = list.min.x + sc(4.0);
    header_row(v, ui, &p, head, &cols, origin, block, modal);
    list_rows(v, host, ui, &p, list, &cols, origin, active, modal);

    // Status line.
    p.line_segment(
        [
            pos2(status.min.x, status.min.y),
            pos2(status.max.x, status.min.y),
        ],
        Stroke::new(1.0, ui::LINE),
    );
    let shown = v.model.len();
    let total = v.model.total();
    let text = if v.model.filter().trim().is_empty() {
        t::sys::status_processes(total)
    } else {
        t::sys::status_filtered(total, shown)
    };
    // The status line takes plain strings (its helper is not converted yet); made for the current language.
    let text = text.resolve();
    let selected = v
        .model
        .selected_proc()
        .map(|s| t::sys::selected_process(Text::data(s.name.clone()), s.pid).resolve())
        .unwrap_or_default();
    crate::view::status::paint(
        ui,
        &p,
        status,
        Id::unique(("proc-status", block)),
        sc(10.0),
        &[text],
        "",
        &selected,
        true,
        font(12.0),
        font(12.0),
        ui::DIM.c(),
    );

    if let Some(a) = v.ask.clone() {
        overlay(v, ui, body, block, &a);
    }
}

/// A segment of the view switch.
fn segment(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: Id,
    label: &Text,
    on: bool,
    enabled: bool,
) -> bool {
    let resp = ui.interact(
        rect,
        id,
        if enabled {
            Sense::CLICK
        } else {
            Sense::hover()
        },
    );
    if on {
        p.rect_filled(rect, style::round(style::RADIUS_SM), ui::SELECTED.c());
    } else if resp.hovered() && enabled {
        p.rect_filled(rect, style::round(style::RADIUS_SM), ui::HOVER.c());
    }
    p.text_t(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font(12.5),
        if on { ui::STRONG.c() } else { ui::DIM.c() },
    );
    resp.clicked() && enabled
}

fn toolbar(
    v: &mut ProcView,
    ui: &egui::Ui,
    p: &egui::Painter,
    bar: Rect,
    block: tangram_layout::BlockId,
    modal: bool,
) {
    let cy = bar.center().y;
    let mut x = bar.min.x + sc(6.0);
    for (label, detailed) in [
        (t::sys::mode_compact(), false),
        (t::sys::mode_detailed(), true),
    ] {
        let w = text_width(p, &label.resolve(), &font(12.5)) + sc(18.0);
        let r = Rect::from_center_size(pos2(x + w / 2.0, cy), vec2(w, sc(24.0)));
        x += w + sc(2.0);
        if segment(
            ui,
            p,
            r,
            Id::unique(("proc-mode", block, detailed)),
            &label,
            v.detailed == detailed,
            !modal,
        ) {
            v.set_detailed(detailed);
        }
    }
    x += sc(10.0);
    let btn = |x: f32| Rect::from_center_size(pos2(x + sc(12.0), cy), vec2(sc(24.0), sc(24.0)));
    // Tree switch: only in the detailed view.
    if v.detailed
        && ui::icon_button(
            ui,
            p,
            btn(x),
            Id::unique(("proc-tree", block)),
            "sitemap",
            &t::sys::tree_view(),
            v.model.as_tree,
        )
        && !modal
    {
        let on = !v.model.as_tree;
        v.model.set_as_tree(on);
    }
    if v.detailed {
        x += sc(28.0);
    }
    if ui::icon_button(
        ui,
        p,
        btn(x),
        Id::unique(("proc-find", block)),
        "magnifying-glass",
        &t::sys::find_tip(),
        v.filter.is_some(),
    ) && !modal
    {
        if v.filter.is_some() {
            v.close_filter();
        } else {
            v.open_filter();
        }
    }
    if let Some(e) = &v.error {
        p.with_clip_rect(Rect::from_min_max(pos2(x + sc(40.0), bar.min.y), bar.max))
            .text_t(
                pos2(bar.max.x - sc(8.0), cy),
                Align2::RIGHT_CENTER,
                e,
                font(12.0),
                ui::ERROR.c(),
            );
    }
}

fn filter_bar(
    v: &mut ProcView,
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    block: tangram_layout::BlockId,
    active: bool,
    modal: bool,
) {
    let cy = r.center().y;
    crate::icons::paint(
        p,
        "magnifying-glass",
        pos2(r.min.x + sc(16.0), cy),
        sc(12.0),
        ui::DIM.c(),
    );
    let x = Rect::from_center_size(pos2(r.max.x - sc(16.0), cy), vec2(sc(20.0), sc(20.0)));
    if ui::icon_button(
        ui,
        p,
        x,
        Id::unique(("proc-filter-x", block)),
        "xmark",
        &t::sys::find_close_tip(),
        false,
    ) && !modal
    {
        v.close_filter();
        return;
    }
    let field = Rect::from_min_max(
        pos2(r.min.x + sc(30.0), r.min.y + sc(4.0)),
        pos2(r.max.x - sc(34.0), r.max.y - sc(4.0)),
    );
    if field.width() < sc(30.0) {
        return;
    }
    let focused = v.filter_focus && !modal;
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
        Id::unique(("proc-filter", block)),
        Sense::click_and_drag(),
    );
    let mut scroll = v.filter_scroll;
    if let Some(f) = &mut v.filter {
        if crate::view::lineedit::context_menu(&resp, f) {
            let t = f.text().to_owned();
            v.model.set_filter(&t);
        }
        if !modal && crate::view::lineedit::mouse(ui, &resp, f, p, &font(13.0), inner, scroll) {
            v.filter_focus = true;
        }
        if f.text().is_empty() && !focused {
            p.text_t(
                pos2(inner.min.x + sc(2.0), cy),
                Align2::LEFT_CENTER,
                t::sys::filter_hint(),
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

#[allow(clippy::too_many_arguments)]
fn header_row(
    v: &mut ProcView,
    ui: &egui::Ui,
    p: &egui::Painter,
    head: Rect,
    cols: &[(Col, f32, f32)],
    origin: f32,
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
    let cy = head.center().y;
    let hp = p.with_clip_rect(head);
    for (col, x0, x1) in cols {
        let (x0, x1) = (origin + x0, origin + x1);
        let r = Rect::from_min_max(pos2(x0, head.min.y), pos2(x1, head.max.y));
        let resp = ui.interact(
            r,
            Id::unique(("proc-head", block, *col as u8)),
            Sense::CLICK,
        );
        if resp.hovered() && !modal {
            hp.rect_filled(
                r.shrink(sc(2.0)),
                style::round(style::RADIUS_SM),
                ui::HOVER.c(),
            );
        }
        let on = v.model.sort == col.sort();
        let color = if on { ui::STRONG.c() } else { ui::DIM.c() };
        let label = col.label();
        let tw = text_width(p, &label.resolve(), &font(12.0));
        let tx = if col.right() {
            x1 - tw - sc(18.0)
        } else {
            x0 + sc(6.0)
        };
        hp.with_clip_rect(r)
            .text_t(pos2(tx, cy), Align2::LEFT_CENTER, label, font(12.0), color);
        if on {
            let icon = if v.model.descending {
                "caret-down"
            } else {
                "caret-up"
            };
            crate::icons::paint(&hp, icon, pos2(tx + tw + sc(9.0), cy), sc(10.0), color);
        }
        if resp.clicked() && !modal {
            v.model.click_column(col.sort());
        }
    }
    // The column edges lie on top of the header cells.
    let z = crate::view::zscale::get();
    let mut change: Option<(Col, Option<f32>)> = None;
    for (i, pair) in cols.windows(2).enumerate() {
        let ((left, _, x1), (right, _, _)) = (pair[0], pair[1]);
        let (target, dir) = edge_target(v.detailed, left, right);
        let act = crate::view::colresize::edge(
            ui,
            Id::unique(("proc-edge", block, i)),
            origin + x1,
            head,
            !modal,
        );
        if act.reset {
            change = Some((target, None));
        } else if act.delta != 0.0 {
            let cur = base_width(target, cols, z);
            let room = if target == Col::Name {
                base_width(Col::Command, cols, z) - COMMAND_MIN
            } else {
                slack(cols, z)
            };
            let mut w = crate::view::colresize::resized(cur, dir * act.delta / z, room);
            if target == Col::Name {
                w = w.max(NAME_MIN);
            }
            change = Some((target, Some(w)));
        }
    }
    match change {
        Some((c, Some(w))) => v.widths.set(c, w),
        Some((c, None)) => v.widths.reset(c),
        None => {}
    }
}

/// Text of a cell.
fn cell_text(col: Col, p: &tangram_sys::ProcessInfo, mem_unreadable: bool) -> Text {
    match col {
        Col::Name => Text::data(p.name.clone()),
        Col::Command => Text::data(p.command.clone()),
        Col::Pid => Text::data(p.pid.to_string()),
        Col::Cpu => format::cpu_cell(p.cpu_percent),
        Col::Memory if mem_unreadable => t::sys::dash(),
        Col::Memory => format::bytes(p.memory_bytes as f64),
        Col::User => Text::data(p.user.clone().unwrap_or_default()),
        Col::Started => {
            if p.start_time == 0 {
                Text::data("")
            } else {
                crate::view::dir::format::modified_cell(Some(
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(p.start_time),
                ))
            }
        }
        Col::Threads => Text::data(p.threads.map(|n| n.to_string()).unwrap_or_default()),
        Col::Parent => Text::data(p.parent_pid.map(|n| n.to_string()).unwrap_or_default()),
    }
}

#[allow(clippy::too_many_arguments)]
fn list_rows(
    v: &mut ProcView,
    host: &mut Host,
    ui: &egui::Ui,
    p: &egui::Painter,
    list: Rect,
    cols: &[(Col, f32, f32)],
    origin: f32,
    active: bool,
    modal: bool,
) {
    let block = host.block;
    let lp = p.with_clip_rect(list.intersect(p.clip_rect()));
    let n = v.model.len();
    let total_h = n as f32 * sc(ROW_H);
    let max_scroll = (total_h - list.height()).max(0.0);
    v.page_rows = ((list.height() / sc(ROW_H)).floor() as usize).max(1);
    let free = ui.interact(list, Id::unique(("proc-list", block)), Sense::CLICK);
    if !modal {
        if free.clicked() {
            v.model.select(None);
            v.filter_focus = false;
        }
        if free.secondary_clicked() {
            v.model.select(None);
            let rows = v.context_rows(block, false);
            host.act(ViewAction::Menu {
                rows,
                at: pointer_menu(ui),
            });
        }
        let hovered = ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| list.contains(pos)));
        if hovered {
            let d = ui.input(|i| i.smooth_scroll_delta.y);
            if d != 0.0 {
                v.scroll -= d;
            }
        }
    }
    if v.model.reveal {
        v.model.reveal = false;
        if let Some(r) = v.model.selected_row() {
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
        let (text, color) = if let Some(e) = &v.error {
            (e.clone(), ui::ERROR.c())
        } else if v.model.total() == 0 {
            (t::sys::loading(), ui::DIM.c())
        } else {
            (t::sys::no_match(), ui::DIM.c())
        };
        lp.text_t(
            list.min + vec2(sc(12.0), sc(12.0)),
            Align2::LEFT_TOP,
            text,
            font(13.0),
            color,
        );
        return;
    }

    let first = (v.scroll / sc(ROW_H)).floor() as usize;
    let tree = v.model.is_tree();
    let mut toggle: Option<u32> = None;
    let mut menu = false;
    let mut select: Option<u32> = None;
    for i in first..n.min(first + v.page_rows + 2) {
        let Some((row, proc)) = v.model.row(i) else {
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
            Id::unique(("proc-row", block, i)),
            if modal { Sense::hover() } else { Sense::CLICK },
        );
        let selected = v.model.is_selected(proc.pid);
        let mem_unreadable = v.model.memory_unreadable(proc);
        if selected {
            lp.rect_filled(r, style::round(style::RADIUS_SM), ui::SELECTED.c());
            if active && !v.filter_focus {
                lp.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    Stroke::new(1.0, ui::ACCENT),
                    StrokeKind::Inside,
                );
            }
        } else if resp.hovered() && !modal {
            lp.rect_filled(r, style::round(style::RADIUS_SM), ui::HOVER.c());
        }
        let cy = r.center().y;
        let hover_x = if resp.hovered() && !modal {
            ui.input(|i| i.pointer.hover_pos()).map(|pos| pos.x)
        } else {
            None
        };
        let mut tip: Option<Text> = None;
        for (col, x0, x1) in cols {
            let (mut x0, x1) = (origin + x0, origin + x1);
            let cell_x0 = x0;
            let clip = Rect::from_min_max(pos2(x0, r.min.y), pos2(x1, r.max.y)).intersect(list);
            let cp = lp.with_clip_rect(clip);
            if *col == Col::Name && tree {
                x0 += row.depth as f32 * sc(INDENT);
                if row.kids {
                    let icon = if row.open {
                        "caret-down"
                    } else {
                        "caret-right"
                    };
                    let c = pos2(x0 + sc(9.0), cy);
                    crate::icons::paint(&cp, icon, c, sc(10.0), ui::dim_on(selected));
                    let hit = Rect::from_center_size(c, vec2(sc(16.0), sc(ROW_H)));
                    let caret = ui.interact(
                        hit.intersect(list),
                        Id::unique(("proc-caret", block, i)),
                        if modal { Sense::hover() } else { Sense::CLICK },
                    );
                    if caret.clicked() {
                        toggle = Some(proc.pid);
                    }
                }
                x0 += sc(16.0);
            }
            let full = cell_text(*col, proc, mem_unreadable);
            // A text that does not fit is shortened with "…" (the full text is in the tooltip).
            let text = if col.right() {
                full.clone()
            } else {
                let room = x1 - (x0 + sc(6.0)) - sc(4.0);
                let s = full.resolve();
                if crate::view::colresize::is_cut(text_width(p, &s, &font(12.5)), room) {
                    let short = crate::view::status::ellipsize(&s, room, &|c| {
                        text_width(p, c, &font(12.5))
                    });
                    Text::data(short)
                } else {
                    full.clone()
                }
            };
            let (pos, align) = if col.right() {
                (pos2(x1 - sc(18.0), cy), Align2::RIGHT_CENTER)
            } else {
                (pos2(x0 + sc(6.0), cy), Align2::LEFT_CENTER)
            };
            let unreadable = *col == Col::Memory && mem_unreadable;
            let color = if *col == Col::Name {
                ui::TEXT.c()
            } else {
                ui::dim_on(selected)
            };
            if unreadable && hover_x.is_some_and(|hx| hx >= cell_x0 && hx < x1) {
                tip = Some(t::sys::mem_unavailable());
            } else if hover_x.is_some_and(|hx| hx >= cell_x0 && hx < x1) {
                let avail = if col.right() {
                    x1 - sc(18.0) - cell_x0
                } else {
                    x1 - (x0 + sc(6.0))
                };
                if crate::view::colresize::is_cut(
                    text_width(p, &full.resolve(), &font(12.5)),
                    avail,
                ) {
                    tip = Some(full.clone());
                }
            }
            cp.text_t(pos, align, text, font(12.5), color);
        }
        if let Some(t) = tip {
            resp.clone().on_hover_t(t);
        }
        if modal {
            continue;
        }
        if resp.clicked() {
            v.filter_focus = false;
            select = Some(proc.pid);
        }
        if resp.double_clicked() && row.kids {
            toggle = Some(proc.pid);
        }
        if resp.secondary_clicked() {
            select = Some(proc.pid);
            menu = true;
        }
    }
    if let Some(pid) = select {
        v.model.select(Some(pid));
    }
    if let Some(pid) = toggle {
        v.model.toggle(pid);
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
            Id::unique(("proc-scroll", block)),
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

/// The question before terminating, over the list.
fn overlay(v: &mut ProcView, ui: &egui::Ui, body: Rect, block: tangram_layout::BlockId, a: &Ask) {
    let p = ui.painter_at(body);
    let _cover = ui.interact(body, Id::unique(("proc-cover", block)), Sense::CLICK);
    p.rect_filled(
        body,
        style::round_bottom(style::RADIUS),
        crate::palette::Tok(crate::palette::AppColor::DimOverlay).c(),
    );
    let w = (body.width() - sc(24.0)).clamp(sc(160.0), sc(440.0));
    let inner_w = w - sc(32.0);
    // On a remote machine the question names it.
    let name = Text::data(a.name.clone());
    let who = match v.machine() {
        Some(h) => t::sys::who_remote(Text::data(h.to_owned()), name, a.pid),
        None => t::sys::who(name, a.pid),
    };
    let (title, mut lines): (Text, Vec<(Text, egui::Color32)>) = if a.tree {
        (
            t::sys::end_tree_title(),
            vec![(
                t::sys::end_tree(
                    a.count.saturating_sub(1),
                    Text::data(a.count.to_string()),
                    who,
                ),
                ui::TEXT.c(),
            )],
        )
    } else {
        (
            t::sys::end_title(),
            vec![(t::sys::end_one(who), ui::TEXT.c())],
        )
    };
    lines.push((t::sys::end_warning(), ui::WARN.c()));
    let galleys: Vec<_> = lines
        .into_iter()
        .map(|(line, c)| (p.layout_t(line, font(13.0), c, inner_w), c))
        .collect();
    let text_h: f32 = galleys.iter().map(|(g, _)| g.size().y + sc(6.0)).sum();
    // The keys of the question, from the table its key handling reads.
    let hint = crate::dialog_keys::layout(
        &p,
        &crate::dialog_keys::two_hints(&t::sys::end_button(), &t::sys::end_cancel(), a.focus),
        ui::DIM.c(),
        inner_w,
    );
    let hint_h = hint.as_ref().map_or(0.0, |h| h.size().y + sc(6.0));
    let h = sc(16.0) + sc(26.0) + text_h + hint_h + sc(46.0);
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
        title,
        font(14.5),
        ui::STRONG.c(),
    );
    y += sc(26.0);
    for (g, c) in galleys {
        let gh = g.size().y;
        pp.galley(pos2(rect.min.x + sc(16.0), y), g, c);
        y += gh + sc(6.0);
    }
    if let Some(h) = hint {
        pp.galley(pos2(rect.min.x + sc(16.0), y), h, ui::DIM.c());
    }
    let by = rect.max.y - sc(16.0) - sc(28.0);
    let mut bx = rect.max.x - sc(16.0);
    let mut clicked: Option<usize> = None;
    for (i, (label, danger)) in [(t::sys::end_button(), true), (t::sys::end_cancel(), false)]
        .into_iter()
        .enumerate()
        .rev()
    {
        let bw = ui::button_width(&pp, &label).max(sc(90.0));
        let r = Rect::from_min_size(pos2(bx - bw, by), vec2(bw, sc(28.0)));
        bx -= bw + sc(8.0);
        if ui::button(
            ui,
            &pp,
            r,
            Id::unique(("proc-q-btn", block, i)),
            &label,
            danger,
            a.focus == i,
            true,
        ) {
            clicked = Some(i);
        }
    }
    match clicked {
        Some(0) => v.confirm_kill(),
        Some(_) => v.ask = None,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(detailed: bool, w: f32) -> Vec<(Col, f32, f32)> {
        let c = columns(detailed, w, &ColWidths::default());
        let mut end = 0.0;
        for (_, x0, x1) in &c {
            assert!((x0 - end).abs() < 0.01, "contiguous at {w}");
            assert!(x1 >= x0, "no negative width");
            end = *x1;
        }
        assert!(end <= w + 0.01, "inside {w}: {end}");
        assert_eq!(c[0].0, Col::Name, "the name always stays");
        c
    }

    #[test]
    fn wide_lists_show_every_column() {
        let c = check(false, 900.0);
        assert_eq!(c.len(), 5);
        let c = check(true, 1400.0);
        assert_eq!(c.len(), 9);
        let cmd = c
            .iter()
            .find(|c| c.0 == Col::Command)
            .map_or(0.0, |c| c.2 - c.1);
        assert!(cmd >= COMMAND_MIN);
    }

    #[test]
    fn narrow_lists_drop_columns_from_the_end() {
        let c = check(false, 380.0);
        assert!(c.iter().all(|c| c.0 != Col::User), "user goes first");
        assert!(c.iter().any(|c| c.0 == Col::Cpu));
        // Narrow: the PID goes, CPU and memory stay and the name gets what is left.
        let c = check(false, 300.0);
        assert!(
            c.iter().all(|c| c.0 != Col::Pid),
            "pid goes before the numbers"
        );
        assert!(c.iter().any(|c| c.0 == Col::Cpu) && c.iter().any(|c| c.0 == Col::Memory));
        assert!(width_of(&c, Col::Name) >= NAME_FLOOR);
        let c = check(false, 240.0);
        assert!(c.iter().any(|c| c.0 == Col::Cpu) && c.iter().any(|c| c.0 == Col::Memory));
        let c = check(false, 190.0);
        assert!(
            c.iter().all(|c| c.0 != Col::Memory),
            "memory goes before the CPU"
        );
        assert!(c.iter().any(|c| c.0 == Col::Cpu));
        for w in [0.0, 100.0, 200.0, 300.0, 500.0, 700.0, 1000.0] {
            check(false, w);
            check(true, w);
        }
        let c = check(true, 120.0);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn head_clicks_map_to_sort_keys() {
        assert_eq!(Col::Cpu.sort(), ProcSort::Cpu);
        assert_eq!(Col::Parent.sort(), ProcSort::Parent);
    }

    fn width_of(c: &[(Col, f32, f32)], col: Col) -> f32 {
        c.iter().find(|c| c.0 == col).map_or(0.0, |c| c.2 - c.1)
    }

    #[test]
    fn dragged_widths_apply_and_reset() {
        let mut ov = ColWidths::default();
        let std = columns(false, 900.0, &ov);
        assert_eq!(width_of(&std, Col::User), 130.0);
        ov.set(Col::User, 200.0);
        let c = columns(false, 900.0, &ov);
        assert_eq!(width_of(&c, Col::User), 200.0);
        assert_eq!(c.last().map(|c| c.2), Some(900.0));
        ov.reset(Col::User);
        assert_eq!(columns(false, 900.0, &ov), std);
    }

    #[test]
    fn dragged_name_width_in_the_detailed_view() {
        let mut ov = ColWidths::default();
        ov.set(Col::Name, 300.0);
        let c = columns(true, 1400.0, &ov);
        assert_eq!(width_of(&c, Col::Name), 300.0);
        assert!(width_of(&c, Col::Command) >= COMMAND_MIN);
        // Too wide a request leaves the command its minimum.
        ov.set(Col::Name, 5000.0);
        let c = columns(true, 1400.0, &ov);
        assert!(width_of(&c, Col::Command) >= COMMAND_MIN - 0.01);
    }

    #[test]
    fn wide_dragged_columns_still_leave_the_name_its_room() {
        let mut ov = ColWidths::default();
        ov.set(Col::User, 600.0);
        let c = columns(false, 500.0, &ov);
        assert_eq!(c[0].0, Col::Name);
        assert!(
            c.iter().all(|c| c.0 != Col::User),
            "dropped instead of squeezing the name"
        );
        assert!(width_of(&c, Col::Name) >= NAME_MIN);
    }

    #[test]
    fn edges_resize_the_fixed_neighbour() {
        // Name (flexible) | Pid: Pid grows when dragged to the left.
        assert_eq!(edge_target(false, Col::Name, Col::Pid), (Col::Pid, -1.0));
        assert_eq!(edge_target(false, Col::Pid, Col::Cpu), (Col::Pid, 1.0));
        assert_eq!(edge_target(true, Col::Name, Col::Command), (Col::Name, 1.0));
        assert_eq!(edge_target(true, Col::Command, Col::Pid), (Col::Pid, -1.0));
    }
}
