//! Drawing of the import preview ("Importieren …" of the connections block): title, file, counts, one line
//! per session with its check mark, status and notes, and the buttons. The state is in `connview/import.rs`.

use eframe::egui::{self, Align2, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_config::Key;
use tangram_config::mobaxterm::{ImportEntry, ImportItem, ImportStatus};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::BlockId;

use super::{
    BTN_GAP, BTN_H, BTN_ROW_GAP, ERROR_TEXT, HOVER_BG, MUTED, Painted, SCROLLED_LIST_ROWS,
    SELECTED_BG, button_ex, fit_text, font, text_width, wrap_slots,
};
use crate::app::{DIM_TEXT, HEADER_TEXT};
use crate::connview::{ConnView, ImportAct, ImportPanel};
use crate::style::{self, Tone};
use crate::view::zscale::sc;

/// Height of a line of the preview (two lines of text).
const ROW_H: f32 = 42.0;
/// Size of the check box.
const BOX: f32 = 14.0;

/// The status chip of a line.
fn status_chip(item: &ImportItem) -> (Text, Tone) {
    match item.status {
        ImportStatus::New => (t::import::status_new(), Tone::Ok),
        ImportStatus::WithNotes => (t::import::status_notes(), Tone::Warn),
        ImportStatus::Exists(_) => (t::import::status_exists(), Tone::Neutral),
        ImportStatus::Unusable(_) => (t::import::status_unusable(), Tone::Err),
    }
}

/// The second line: why it cannot be imported, what it duplicates, or its first note (and how many more).
fn detail(item: &ImportItem) -> Option<Text> {
    match &item.status {
        ImportStatus::Unusable(why) => Some(why.text()),
        ImportStatus::Exists(name) => Some(t::import::exists_as(Text::data(name.clone()))),
        _ => {
            let first = item.notes.first()?.text();
            Some(match item.notes.len() {
                1 => first,
                n => t::conn::concat(
                    first,
                    t::conn::concat(Text::data(" "), t::import::more_notes(n - 1)),
                ),
            })
        }
    }
}

/// The tooltip of a line: all notes, one per line, and the folder.
fn tooltip(item: &ImportItem, panel: &ImportPanel) -> Option<Text> {
    // Name and target first: in a narrow block both may be cut off in the line.
    let mut lines: Vec<Text> = vec![name_text(item)];
    let target = target_text(item);
    if !target.is_empty() {
        lines.push(Text::data(target));
    }
    if let Some(d) = detail_of_exists(item) {
        lines.push(d);
    }
    if let ImportStatus::Unusable(why) = &item.status {
        lines.push(why.text());
    }
    lines.extend(item.notes.iter().map(|n| n.text()));
    if !item.folder.is_empty() {
        lines.push(panel.folder_tip(&item.folder));
    }
    lines.into_iter().reduce(t::conn::lines)
}

/// "Same target as …" of a line that is already there (for the tooltip).
fn detail_of_exists(item: &ImportItem) -> Option<Text> {
    match &item.status {
        ImportStatus::Exists(name) => Some(t::import::exists_as(Text::data(name.clone()))),
        _ => None,
    }
}

/// `user@host:port`, with the jump hosts of an SSH session.
fn target_text(item: &ImportItem) -> String {
    match &item.entry {
        Some(ImportEntry::Ssh(e)) if e.proxy_jump.is_some() => t::import::target_via(
            Text::data(e.proxy_jump.clone().unwrap_or_default()),
            Text::data(item.target()),
        )
        .resolve(),
        _ => item.target(),
    }
}

/// The name shown: the name in MobaXterm, with the new name if it had to change.
fn name_text(item: &ImportItem) -> Text {
    match &item.entry {
        Some(e)
            if e.name() != item.source_name && !matches!(item.status, ImportStatus::Exists(_)) =>
        {
            t::import::renamed(
                Text::data(item.source_name.clone()),
                Text::data(e.name().to_owned()),
            )
        }
        Some(e) if item.source_name.trim().is_empty() => Text::data(e.name().to_owned()),
        _ => Text::data(item.source_name.clone()),
    }
}

fn tags_of(item: &ImportItem) -> &[String] {
    match &item.entry {
        Some(ImportEntry::Ssh(e)) => &e.tags,
        Some(ImportEntry::Rdp(e)) => &e.tags,
        None => &[],
    }
}

/// The check box of a line.
pub(super) fn paint_box(p: &egui::Painter, center: egui::Pos2, checked: bool, enabled: bool) {
    let r = Rect::from_center_size(center, vec2(sc(BOX), sc(BOX)));
    let accent = style::accent();
    if checked {
        p.rect_filled(r, style::round(3.0), accent);
        let c = style::text_on(accent);
        let w = r.width();
        let pts = [
            pos2(r.min.x + w * 0.22, r.min.y + w * 0.52),
            pos2(r.min.x + w * 0.42, r.min.y + w * 0.72),
            pos2(r.min.x + w * 0.78, r.min.y + w * 0.30),
        ];
        p.line_segment([pts[0], pts[1]], Stroke::new(1.8, c));
        p.line_segment([pts[1], pts[2]], Stroke::new(1.8, c));
    } else {
        p.rect_stroke(
            r,
            style::round(3.0),
            Stroke::new(1.2, if enabled { DIM_TEXT.c() } else { MUTED.c() }),
            StrokeKind::Inside,
        );
    }
}

/// Heights of the fixed parts of the preview: title, three head lines and the gap below them.
fn head_height() -> f32 {
    sc(28.0) + 3.0 * sc(19.0) + sc(4.0)
}

/// Height the preview needs for the list `list_h` high: head, list, the error line (if any), the gap
/// and the button rows.
fn needed_height(list_h: f32, has_error: bool, btn_block: f32) -> f32 {
    head_height() + list_h + if has_error { sc(22.0) } else { 0.0 } + sc(8.0) + btn_block
}

/// True when the preview must scroll as a whole: not even one list row fits above the buttons.
fn scrolls_as_a_whole(avail: f32, has_error: bool, btn_block: f32) -> bool {
    avail < needed_height(sc(ROW_H), has_error, btn_block)
}

/// Whether the scroll area must be brought to the selection or the focused button: only when
/// they changed since the last frame (the first frame only records them, so the title stays in view).
fn follow_target<T: PartialEq>(last: Option<T>, now: &T) -> bool {
    last.is_some_and(|l| l != *now)
}

/// Whether the list under the pointer takes the wheel (`delta` positive: up) instead of the scroll area: it
/// has more lines than shown and can move that way. At its end the wheel passes on to the area, so a low
/// block whose viewport shows only the list can still be scrolled to the buttons or the title.
fn list_can_scroll(first: usize, n: usize, shown: usize, delta: f32) -> bool {
    if delta > 0.0 {
        first > 0
    } else if delta < 0.0 {
        first + shown < n
    } else {
        n > shown
    }
}

/// The buttons of the preview, wrapped into rows for a width.
struct Lay {
    labels: Vec<Text>,
    widths: Vec<f32>,
    slots: Vec<(f32, usize)>,
    btn_block: f32,
}

impl Lay {
    fn new(p: &egui::Painter, panel: &ImportPanel, width: f32) -> Self {
        let labels: Vec<Text> = ImportPanel::BUTTONS
            .iter()
            .map(|a| panel.label(*a))
            .collect();
        let widths: Vec<f32> = labels
            .iter()
            .map(|l| (text_width(p, &l.resolve(), 13.0) + sc(30.0)).min(width))
            .collect();
        let (slots, btn_rows) = wrap_slots(&widths, width, sc(BTN_GAP));
        let btn_block =
            btn_rows as f32 * sc(BTN_H) + btn_rows.saturating_sub(1) as f32 * sc(BTN_ROW_GAP);
        Self {
            labels,
            widths,
            slots,
            btn_block,
        }
    }
}

/// Runs `content` with the rectangle of the whole content (`total` high, `w` wide) in a vertical scroll
/// area over `area`. The wheel scrolls the area, except while `list_takes_wheel`.
fn in_scroll_area(
    ui: &egui::Ui,
    area: Rect,
    salt: (&'static str, BlockId),
    (w, total): (f32, f32),
    list_takes_wheel: bool,
    content: impl FnOnce(&egui::Ui, Rect),
) {
    let mut wui = super::inputs::child_ui(ui, Id::unique((salt.0, salt.1)), area, area);
    let source = if list_takes_wheel {
        egui::scroll_area::ScrollSource::SCROLL_BAR
    } else {
        egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL
    };
    egui::ScrollArea::vertical()
        .id_salt((salt.0, "area", salt.1))
        .auto_shrink([false, false])
        .min_scrolled_height(0.0)
        .max_height(area.height())
        .scroll_source(source)
        .show(&mut wui, |wui| {
            let (origin, _) = wui.allocate_exact_size(vec2(w, total), Sense::hover());
            content(wui, origin);
        });
}

/// Draws the preview into `inner` and handles the mouse. In a block too low for the list, everything
/// (title, list, buttons) scrolls as a whole, like the connection list.
pub(super) fn paint(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    id: BlockId,
    view: &mut ConnView,
    out: &mut Painted,
) {
    let Some(panel) = view.import_panel() else {
        return;
    };
    let has_error = panel.error.is_some();
    let state_key = Id::unique(("conn-import-follow", id));
    let chosen = {
        let lay = Lay::new(&p.with_clip_rect(inner), panel, inner.width());
        if !scrolls_as_a_whole(inner.height(), has_error, lay.btn_block) {
            ui.ctx()
                .data_mut(|d| d.remove::<(usize, Option<usize>)>(state_key));
            let mut chosen = None;
            paint_body(ui, p, inner, id, panel, &lay, false, &mut chosen);
            chosen
        } else {
            // The scroll bar takes some room on the right.
            let w = (inner.width() - sc(10.0)).max(40.0);
            let lay = Lay::new(&p.with_clip_rect(inner), panel, w);
            let rows = panel.items.len().clamp(1, SCROLLED_LIST_ROWS);
            let total = needed_height(rows as f32 * sc(ROW_H), has_error, lay.btn_block);
            // Where the list was drawn last frame: the wheel over it scrolls the list while it can.
            let over_list = ui.input(|i| i.pointer.hover_pos()).is_some_and(|pos| {
                ui.ctx()
                    .data(|d| d.get_temp::<Rect>(Id::unique(("conn-import-list", id))))
                    .is_some_and(|r| r.contains(pos))
            });
            let delta = ui.input(|i| i.smooth_scroll_delta.y);
            let list_takes_wheel = over_list
                && list_can_scroll(
                    panel.first,
                    panel.items.len(),
                    rows.min(SCROLLED_LIST_ROWS),
                    delta,
                );
            let mut chosen = None;
            in_scroll_area(
                ui,
                inner,
                ("conn-import-scrolled", id),
                (w, total),
                list_takes_wheel,
                |wui, origin| {
                    let rp = wui.painter().clone();
                    let rect = Rect::from_min_size(origin.min, vec2(w, total));
                    paint_body(wui, &rp, rect, id, panel, &lay, true, &mut chosen);
                },
            );
            chosen
        }
    };
    if let Some(a) = chosen
        && let Some(c) = view.import_act(a)
    {
        out.cmds.push(c);
    }
}

/// The preview in `rect` (tall enough for the head, the list and the buttons). `scrolled`: `rect` is the
/// content of a scroll area, the list shows few lines and the area follows selection and focus.
#[allow(clippy::too_many_arguments)]
fn paint_body(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    id: BlockId,
    panel: &mut ImportPanel,
    lay: &Lay,
    scrolled: bool,
    chosen: &mut Option<ImportAct>,
) {
    let pp = p.with_clip_rect(inner);
    let mut y = inner.min.y;
    // Title and key hint.
    let title_h = sc(28.0);
    let title = panel.source.title();
    let title_w = text_width(&pp, &title.resolve(), 15.0);
    pp.text_t(
        pos2(inner.min.x, y + title_h / 2.0),
        Align2::LEFT_CENTER,
        title,
        font(15.0),
        HEADER_TEXT.c(),
    );
    let hint = t::import::hint_keys(Key::Enter.label(), Key::Escape.label(), Key::Space.label());
    let hint_w = text_width(&pp, &hint.resolve(), 11.5);
    if inner.max.x - hint_w >= inner.min.x + title_w + sc(16.0) {
        pp.text_t(
            pos2(inner.max.x, y + title_h / 2.0),
            Align2::RIGHT_CENTER,
            hint,
            font(11.5),
            DIM_TEXT.c(),
        );
    }
    y += title_h;
    // File, counts, the promise about passwords.
    let lines = [
        (panel.place(), DIM_TEXT.c()),
        (panel.summary(), HEADER_TEXT.c()),
        (t::import::no_passwords(), DIM_TEXT.c()),
    ];
    for (k, (text, color)) in lines.into_iter().enumerate() {
        let full = text.resolve();
        let shown = fit_text(&pp, &full, 12.0, inner.width());
        let cut = shown != full;
        pp.text_t(
            pos2(inner.min.x, y + sc(9.0)),
            Align2::LEFT_CENTER,
            Text::data(shown),
            font(12.0),
            color,
        );
        if cut {
            // A shortened line can be read in full in its tooltip.
            let r = Rect::from_min_size(pos2(inner.min.x, y), vec2(inner.width(), sc(19.0)));
            ui.interact(r, Id::unique(("conn-import-head", id, k)), Sense::hover())
                .on_hover_t(text);
        }
        y += sc(19.0);
    }
    y += sc(4.0);

    // Buttons at the bottom, the error above them.
    let (labels, widths, slots) = (&lay.labels, &lay.widths, &lay.slots);
    let btn_y = inner.max.y - lay.btn_block;
    let mut list_bottom = btn_y - sc(8.0);
    if let Some(err) = &panel.error {
        let shown = fit_text(&pp, &err.resolve(), 12.0, inner.width());
        pp.text_t(
            pos2(inner.min.x, list_bottom - sc(9.0)),
            Align2::LEFT_CENTER,
            Text::data(shown),
            font(12.0),
            ERROR_TEXT.c(),
        );
        list_bottom -= sc(22.0);
    }

    // The list.
    let row_h = sc(ROW_H);
    let list = Rect::from_min_max(pos2(inner.min.x, y), pos2(inner.max.x, list_bottom.max(y)));
    let n = panel.items.len();
    let visible = ((list.height() / row_h).floor() as usize).max(1);
    let mut wheel = None;
    if ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| list.contains(pos))) {
        let delta = ui.input(|i| i.smooth_scroll_delta.y);
        if delta != 0.0 && (!scrolled || list_can_scroll(panel.first, n, visible, delta)) {
            let rows = (delta / row_h).round() as isize;
            wheel = Some(if rows == 0 {
                delta.signum() as isize
            } else {
                rows
            });
        }
    }
    if scrolled {
        // The area gives the wheel to the list only where the list scrolls itself.
        ui.ctx()
            .data_mut(|d| d.insert_temp(Id::unique(("conn-import-list", id)), list));
    }
    panel.follow(wheel, visible);
    if list.height() >= row_h {
        let lp = pp.with_clip_rect(list);
        let mut clicked = None;
        for k in panel.first..(panel.first + visible).min(n) {
            let item = &panel.items[k];
            let checked = panel.checked.get(k).copied().unwrap_or(false);
            let r = Rect::from_min_size(
                pos2(list.min.x, list.min.y + (k - panel.first) as f32 * row_h),
                vec2(list.width(), row_h - sc(2.0)),
            );
            if scrolled && k == panel.cursor && panel.focus.is_none() {
                // Selection moved by a key: bring the line into view in the outer area.
                let key = Id::unique(("conn-import-follow", id));
                let now = (panel.cursor, None::<usize>);
                let last = ui.ctx().data(|d| d.get_temp::<(usize, Option<usize>)>(key));
                if follow_target(last, &now) {
                    ui.scroll_to_rect(r, None);
                }
                ui.ctx().data_mut(|d| d.insert_temp(key, now));
            }
            let resp = ui.interact(r, Id::unique(("conn-import-row", id, k)), Sense::CLICK);
            if k == panel.cursor && panel.focus.is_none() {
                lp.rect_filled(r, style::round(style::RADIUS_SM), SELECTED_BG);
            } else if resp.hovered() {
                lp.rect_filled(r, style::round(style::RADIUS_SM), HOVER_BG);
            }
            let enabled = item.selectable();
            let detail = detail(item);
            // A line without a second line keeps its text in the middle.
            let top = r.min.y + row_h * if detail.is_some() { 0.30 } else { 0.5 };
            let bottom = r.min.y + row_h * 0.72;
            paint_box(&lp, pos2(r.min.x + sc(14.0), top), checked, enabled);
            // Right of the first line: kind, tag and status.
            let mut right = r.max.x - sc(8.0);
            let (status, tone) = status_chip(item);
            right = style::paint_chip_right(&lp, right, top, &status, tone)
                .min
                .x
                - sc(6.0);
            for tag in tags_of(item).iter().rev() {
                right =
                    style::paint_chip_right(&lp, right, top, &Text::data(tag.clone()), Tone::Key)
                        .min
                        .x
                        - sc(6.0);
            }
            if let Some(e) = &item.entry {
                let (kind, tone) = if e.is_rdp() {
                    (t::import::kind_rdp(), Tone::Info)
                } else {
                    (t::import::kind_ssh(), Tone::Ssh)
                };
                right = style::paint_chip_right(&lp, right, top, &kind, tone).min.x - sc(8.0);
            }
            // Name and target.
            let left = r.min.x + sc(30.0);
            let room = (right - left).max(0.0);
            let name = fit_text(&lp, &name_text(item).resolve(), 13.5, room);
            let name_w = text_width(&lp, &name, 13.5);
            lp.text_t(
                pos2(left, top),
                Align2::LEFT_CENTER,
                Text::data(name),
                font(13.5),
                if enabled { HEADER_TEXT.c() } else { MUTED.c() },
            );
            let target = target_text(item);
            let target_room = room - name_w - sc(10.0);
            if !target.is_empty() && target_room > sc(30.0) {
                lp.text_t(
                    pos2(left + name_w + sc(10.0), top),
                    Align2::LEFT_CENTER,
                    Text::data(fit_text(&lp, &target, 12.0, target_room)),
                    font(12.0),
                    DIM_TEXT.c(),
                );
            }
            if let Some(d) = detail {
                let color = match item.status {
                    ImportStatus::WithNotes => style::chip_colors(Tone::Warn).text,
                    ImportStatus::Unusable(_) => ERROR_TEXT.c(),
                    _ => DIM_TEXT.c(),
                };
                let room = r.max.x - sc(8.0) - left;
                lp.text_t(
                    pos2(left, bottom),
                    Align2::LEFT_CENTER,
                    Text::data(fit_text(&lp, &d.resolve(), 12.0, room)),
                    font(12.0),
                    color,
                );
            }
            let resp = match tooltip(item, panel) {
                Some(tip) => resp.on_hover_t(tip),
                None => resp,
            };
            if resp.clicked() {
                clicked = Some(k);
            }
        }
        if let Some(k) = clicked {
            panel.cursor = k;
            panel.focus = None;
            panel.toggle(k);
        }
        super::paint_scroll_thumb(&lp, list, n, visible, panel.first);
    }

    // The buttons.
    if scrolled && let Some(j) = panel.focus {
        // Tab onto a button brings it into view in the outer area.
        let key = Id::unique(("conn-import-follow", id));
        let now = (panel.cursor, Some(j));
        let last = ui.ctx().data(|d| d.get_temp::<(usize, Option<usize>)>(key));
        if follow_target(last, &now)
            && let Some(&(dx, row)) = slots.get(j)
        {
            let r = Rect::from_min_size(
                pos2(
                    inner.min.x + dx,
                    btn_y + row as f32 * (sc(BTN_H) + sc(BTN_ROW_GAP)),
                ),
                vec2(widths[j], sc(BTN_H)),
            );
            ui.scroll_to_rect(r, None);
        }
        ui.ctx().data_mut(|d| d.insert_temp(key, now));
    }
    for (j, act) in ImportPanel::BUTTONS.iter().enumerate() {
        let label = &labels[j];
        let (dx, row) = slots[j];
        let r = Rect::from_min_size(
            pos2(
                inner.min.x + dx,
                btn_y + row as f32 * (sc(BTN_H) + sc(BTN_ROW_GAP)),
            ),
            vec2(widths[j], sc(BTN_H)),
        );
        if button_ex(
            ui,
            &pp,
            r,
            Id::unique(("conn-import-btn", id, j)),
            label,
            (panel.enabled(*act), false, *act == ImportAct::Apply),
            panel.focus == Some(j),
            true,
        ) {
            *chosen = Some(*act);
        }
    }
}

/// Vertical offsets of the buttons of the choice (relative to the top of the content) and the total height.
fn choice_layout(picks_before_cancel: &[bool]) -> (Vec<f32>, f32) {
    let mut y = sc(28.0) + sc(6.0);
    let mut ys = Vec::with_capacity(picks_before_cancel.len());
    for gap in picks_before_cancel {
        ys.push(y);
        y += sc(BTN_H) + sc(BTN_ROW_GAP) + sc(2.0);
        if *gap {
            y += sc(8.0);
        }
    }
    (ys, y)
}

/// Draws the choice "Importieren aus" (a MobaXterm file, PuTTY, SuperPuTTY) into `inner` and handles the mouse.
/// In a block too low for all buttons the content scrolls as a whole.
pub(super) fn paint_choice(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    id: BlockId,
    view: &mut ConnView,
    cx: &crate::connview::ListCtx,
) {
    let Some(choice) = view.import_choice() else {
        return;
    };
    let acts = choice.acts();
    let gaps: Vec<bool> = acts
        .iter()
        .enumerate()
        .map(|(j, act)| {
            matches!(act, crate::connview::ChoiceAct::Pick(_))
                && acts.get(j + 1) == Some(&crate::connview::ChoiceAct::Cancel)
        })
        .collect();
    let (ys, total) = choice_layout(&gaps);
    let state_key = Id::unique(("conn-import-choice-follow", id));
    let mut chosen = None;
    if total <= inner.height() {
        ui.ctx().data_mut(|d| d.remove::<usize>(state_key));
        paint_choice_body(ui, p, inner, id, choice, (&acts, &ys), false, &mut chosen);
    } else {
        let w = (inner.width() - sc(10.0)).max(40.0);
        in_scroll_area(
            ui,
            inner,
            ("conn-import-choice-scrolled", id),
            (w, total),
            false,
            |wui, origin| {
                let rp = wui.painter().clone();
                let rect = Rect::from_min_size(origin.min, vec2(w, total));
                paint_choice_body(wui, &rp, rect, id, choice, (&acts, &ys), true, &mut chosen);
            },
        );
    }
    if let Some(a) = chosen {
        view.choice_act(a, cx.connections);
    }
}

/// The choice in `inner`, which is as high as `total` of [`choice_layout`] (or higher).
#[allow(clippy::too_many_arguments)]
fn paint_choice_body(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    id: BlockId,
    choice: &mut crate::connview::ImportChoice,
    (acts, ys): (&[crate::connview::ChoiceAct], &[f32]),
    scrolled: bool,
    chosen: &mut Option<crate::connview::ChoiceAct>,
) {
    let pp = p.with_clip_rect(inner);
    let title_h = sc(28.0);
    let title = t::putty::choose_title();
    let title_w = text_width(&pp, &title.resolve(), 15.0);
    pp.text_t(
        pos2(inner.min.x, inner.min.y + title_h / 2.0),
        Align2::LEFT_CENTER,
        title,
        font(15.0),
        HEADER_TEXT.c(),
    );
    let hint = t::putty::choose_hint(
        Key::ArrowDown.label(),
        Key::Enter.label(),
        Key::Escape.label(),
        Key::ArrowUp.label(),
    );
    let hint_w = text_width(&pp, &hint.resolve(), 11.5);
    if inner.max.x - hint_w >= inner.min.x + title_w + sc(16.0) {
        pp.text_t(
            pos2(inner.max.x, inner.min.y + title_h / 2.0),
            Align2::RIGHT_CENTER,
            hint,
            font(11.5),
            DIM_TEXT.c(),
        );
    }
    let labels: Vec<Text> = acts.iter().map(|a| choice.label(*a)).collect();
    let width = labels
        .iter()
        .map(|l| text_width(&pp, &l.resolve(), 13.0) + sc(30.0))
        .fold(sc(220.0), f32::max)
        .min(inner.width());
    let key = Id::unique(("conn-import-choice-follow", id));
    for (j, act) in acts.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(inner.min.x, inner.min.y + ys[j]),
            vec2(width, sc(BTN_H)),
        );
        if scrolled && choice.cursor == j {
            // The selection moved: bring its button into view in the outer area.
            let last = ui.ctx().data(|d| d.get_temp::<usize>(key));
            if follow_target(last, &j) {
                ui.scroll_to_rect(r, None);
            }
            ui.ctx().data_mut(|d| d.insert_temp(key, j));
        }
        if button_ex(
            ui,
            &pp,
            r,
            Id::unique(("conn-import-choice", id, j)),
            &labels[j],
            (true, false, false),
            choice.cursor == j,
            true,
        ) {
            *chosen = Some(*act);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolls_only_when_a_list_row_and_the_buttons_do_not_fit() {
        let btn = sc(BTN_H);
        let need = needed_height(sc(ROW_H), false, btn);
        assert!(!scrolls_as_a_whole(need, false, btn));
        assert!(!scrolls_as_a_whole(need + 100.0, false, btn));
        assert!(scrolls_as_a_whole(need - 1.0, false, btn));
        // An error line and more button rows raise the threshold.
        assert!(scrolls_as_a_whole(need, true, btn));
        assert!(scrolls_as_a_whole(need, false, 2.0 * btn));
        // Scrolled content (at most the shown list rows) is never lower than the threshold.
        assert!(needed_height(sc(ROW_H), false, btn) <= needed_height(4.0 * sc(ROW_H), false, btn));
    }

    #[test]
    fn list_gives_the_wheel_on_at_its_ends() {
        // 10 lines, 4 shown.
        assert!(list_can_scroll(3, 10, 4, 1.0) && list_can_scroll(3, 10, 4, -1.0));
        assert!(!list_can_scroll(0, 10, 4, 1.0) && list_can_scroll(0, 10, 4, -1.0));
        assert!(list_can_scroll(6, 10, 4, 1.0) && !list_can_scroll(6, 10, 4, -1.0));
        // Everything shown: never.
        assert!(!list_can_scroll(0, 3, 3, 1.0) && !list_can_scroll(0, 3, 3, -1.0));
    }

    #[test]
    fn follows_only_a_change_not_the_first_frame() {
        assert!(!follow_target(None, &(0usize, None::<usize>)));
        assert!(!follow_target(Some((3usize, None::<usize>)), &(3, None)));
        assert!(follow_target(Some((3usize, None::<usize>)), &(4, None)));
        // Tab onto a button, and back to the list.
        assert!(follow_target(Some((3usize, None)), &(3, Some(1usize))));
        assert!(follow_target(Some((3usize, Some(1usize))), &(3, None)));
    }

    #[test]
    fn choice_layout_is_monotonic_and_has_the_gap_before_cancel() {
        let (ys, total) = choice_layout(&[false, false, true, false]);
        assert_eq!(ys.len(), 4);
        assert!(ys.windows(2).all(|w| w[1] > w[0]));
        assert!(total > ys[3] + sc(BTN_H));
        // The gap before "Cancel" is larger than between the others.
        assert!(ys[3] - ys[2] > ys[2] - ys[1]);
    }
}
