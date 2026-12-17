//! Drawing of the import preview ("Importieren …" of the connections block): title, file, counts, one line
//! per session with its check mark, status and notes, and the buttons. The state is in `connview/import.rs`.

use eframe::egui::{self, Align2, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_config::Key;
use tangram_config::mobaxterm::{ImportEntry, ImportItem, ImportStatus};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::BlockId;

use super::{
    BTN_GAP, BTN_H, BTN_ROW_GAP, ERROR_TEXT, HOVER_BG, MUTED, Painted, SELECTED_BG, button_ex,
    fit_text, font, text_width, wrap_slots,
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
fn paint_box(p: &egui::Painter, center: egui::Pos2, checked: bool, enabled: bool) {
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

/// Draws the preview into `inner` and handles the mouse.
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
    // The buttons wrap into rows when the block is narrow.
    let labels: Vec<Text> = ImportPanel::BUTTONS
        .iter()
        .map(|a| panel.label(*a))
        .collect();
    let widths: Vec<f32> = labels
        .iter()
        .map(|l| (text_width(&pp, &l.resolve(), 13.0) + sc(30.0)).min(inner.width()))
        .collect();
    let (slots, btn_rows) = wrap_slots(&widths, inner.width(), sc(BTN_GAP));
    let btn_block =
        btn_rows as f32 * sc(BTN_H) + btn_rows.saturating_sub(1) as f32 * sc(BTN_ROW_GAP);
    let btn_y = inner.max.y - btn_block;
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
    if ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| list.contains(pos))) {
        let delta = ui.input(|i| i.smooth_scroll_delta.y);
        if delta != 0.0 {
            let rows = (delta / row_h).round() as isize;
            let rows = if rows == 0 {
                delta.signum() as isize
            } else {
                rows
            };
            panel.first = (panel.first as isize - rows).clamp(0, n as isize) as usize;
        } else if panel.cursor < panel.first {
            panel.first = panel.cursor;
        } else if panel.cursor >= panel.first + visible {
            panel.first = panel.cursor + 1 - visible;
        }
    } else if panel.cursor < panel.first {
        panel.first = panel.cursor;
    } else if panel.cursor >= panel.first + visible {
        panel.first = panel.cursor + 1 - visible;
    }
    panel.first = panel.first.min(n.saturating_sub(visible));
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
    }

    // The buttons.
    let mut chosen = None;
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
            chosen = Some(*act);
        }
    }
    if let Some(a) = chosen
        && let Some(c) = view.import_act(a)
    {
        out.cmds.push(c);
    }
}

/// Draws the choice "Importieren aus" (a MobaXterm file, PuTTY, SuperPuTTY) into `inner` and handles the mouse.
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
    let pp = p.with_clip_rect(inner);
    let mut y = inner.min.y;
    let title_h = sc(28.0);
    let title = t::putty::choose_title();
    let title_w = text_width(&pp, &title.resolve(), 15.0);
    pp.text_t(
        pos2(inner.min.x, y + title_h / 2.0),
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
            pos2(inner.max.x, y + title_h / 2.0),
            Align2::RIGHT_CENTER,
            hint,
            font(11.5),
            DIM_TEXT.c(),
        );
    }
    y += title_h + sc(6.0);
    let acts = choice.acts();
    let labels: Vec<Text> = acts.iter().map(|a| choice.label(*a)).collect();
    let width = labels
        .iter()
        .map(|l| text_width(&pp, &l.resolve(), 13.0) + sc(30.0))
        .fold(sc(220.0), f32::max)
        .min(inner.width());
    let mut chosen = None;
    for (j, act) in acts.iter().enumerate() {
        let r = Rect::from_min_size(pos2(inner.min.x, y), vec2(width, sc(BTN_H)));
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
            chosen = Some(*act);
        }
        y += sc(BTN_H) + sc(BTN_ROW_GAP) + sc(2.0);
        if matches!(act, crate::connview::ChoiceAct::Pick(_))
            && acts.get(j + 1) == Some(&crate::connview::ChoiceAct::Cancel)
        {
            y += sc(8.0);
        }
    }
    if let Some(a) = chosen {
        view.choice_act(a, cx.connections);
    }
}
