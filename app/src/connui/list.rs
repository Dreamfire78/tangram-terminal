//! The list view of the connections block: the info line, the scrolled content, the buttons and the
//! rows of "Offen"/"Verwalten" (`paint_list`).

use super::*;
use crate::sesslast::name_key;
use crate::view::scrollbar::{self, ScrollBar};
use tangram_config::ConnectionKind;

/// Height below the tabs under which the content scrolls: one list row plus the button rows.
pub(super) fn scroll_threshold(btn_block: f32, row_h: f32) -> f32 {
    row_h + sc(2.0) + btn_block
}

/// Most list rows shown while the content scrolls.
pub(super) const SCROLLED_LIST_ROWS: usize = 4;

/// The info line (message below the list).
pub(super) fn paint_info(p: &egui::Painter, view: &ConnView, x: f32, y: f32, w: f32) {
    if let Some((text, error)) = &view.info {
        p.with_clip_rect(Rect::from_min_size(pos2(x, y), vec2(w, sc(INFO_H))))
            .text_t(
                pos2(x, y + sc(INFO_H) / 2.0),
                Align2::LEFT_CENTER,
                text.clone(),
                font(12.5),
                if *error { ERROR.c() } else { OK_TEXT.c() },
            );
    }
}

/// The list, the info line and the buttons in a vertical scroll area over `area`: used when the
/// block is too low for the fixed layout.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_scrolled(
    ui: &egui::Ui,
    area: Rect,
    id: ConnHost,
    view: &mut ConnView,
    cx: &ListCtx,
    (n_rows, row_h, has_info): (usize, f32, bool),
    (buttons, full_widths): (&[Btn], &[f32]),
    (active, modal, now): (bool, bool, Instant),
    out: &mut Painted,
) {
    // The scroll bar takes some room on the right.
    let w = (area.width() - sc(10.0)).max(40.0);
    let widths: Vec<f32> = full_widths.iter().map(|x| x.min(w)).collect();
    let lay_btn = button_layout(view.section, &widths, w, sc(BTN_GAP));
    view.inline_buttons = lay_btn.inline;
    let (slots, btn_rows) = (&lay_btn.slots, lay_btn.rows);
    let btn_block =
        btn_rows as f32 * sc(BTN_H) + btn_rows.saturating_sub(1) as f32 * sc(BTN_ROW_GAP);
    let list_h = row_h * n_rows.clamp(1, SCROLLED_LIST_ROWS) as f32;
    let info_h = if has_info { sc(INFO_H) + sc(2.0) } else { 0.0 };
    let total = list_h + sc(2.0) + info_h + btn_block;

    // The wheel scrolls the list itself while the pointer is over a list that scrolls.
    let list_key = Id::unique(("conn-scrolled-list", id));
    let list_scrolls = n_rows > SCROLLED_LIST_ROWS;
    let over_list = list_scrolls
        && ui.input(|i| i.pointer.hover_pos()).is_some_and(|pos| {
            ui.ctx()
                .data(|d| d.get_temp::<Rect>(list_key))
                .is_some_and(|r| r.contains(pos))
        });
    let mut wui = inputs::child_ui(ui, Id::unique(("conn-scrolled", id)), area, area);
    let source = if over_list {
        egui::scroll_area::ScrollSource::SCROLL_BAR
    } else {
        egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL
    };
    egui::ScrollArea::vertical()
        .id_salt(("conn-scrolled-area", id))
        .auto_shrink([false, false])
        // egui keeps a scrolled area at least 64 points high by default: not in a block this low.
        .min_scrolled_height(0.0)
        .max_height(area.height())
        .scroll_source(source)
        .show(&mut wui, |wui| {
            let (origin, _) = wui.allocate_exact_size(vec2(w, total), egui::Sense::hover());
            let rp = wui.painter().clone();
            let list = Rect::from_min_size(origin.min, vec2(w, list_h));
            ui.ctx().data_mut(|d| d.insert_temp(list_key, list));
            paint_list(wui, &rp, list, id, view, cx, modal, now, out);
            let mut y = list.max.y + sc(2.0);
            if has_info {
                paint_info(&rp, view, origin.min.x, y, w);
                y += info_h;
            }
            let btn_area = Rect::from_min_size(pos2(origin.min.x, y), vec2(w, btn_block));
            // Tab onto a button brings it into view.
            if active && let crate::connview::Focus::Buttons(i) = view.focus {
                let key = Id::unique(("conn-scrolled-focus", id));
                if wui.ctx().data(|d| d.get_temp::<usize>(key)) != Some(i)
                    && let Some(&(dx, row)) = slots.get(i)
                {
                    let r = Rect::from_min_size(
                        pos2(
                            btn_area.min.x + dx,
                            y + row as f32 * (sc(BTN_H) + sc(BTN_ROW_GAP)),
                        ),
                        vec2(lay_btn.widths[i], sc(BTN_H)),
                    );
                    wui.scroll_to_rect(r, None);
                }
                wui.ctx().data_mut(|d| d.insert_temp(key, i));
            }
            paint_buttons(
                wui, &rp, btn_area, y, &lay_btn, id, view, cx, buttons, active, modal, out,
            );
        });
}

/// Vertical layout of the part below the tabs/search field.
#[derive(Debug, PartialEq)]
pub(super) struct BottomLayout {
    /// Top of the button rows.
    pub(super) btn_y: f32,
    /// Top of the info line; `None` when there is no room for it.
    pub(super) info_y: Option<f32>,
    /// Lower end of the list.
    pub(super) list_bottom: f32,
}

/// Buttons sit at the bottom edge. When the height is short, first the info line goes, then
/// the list; the buttons never move above `top` (tabs and search field stay uncovered).
pub(super) fn bottom_layout(top: f32, bottom: f32, btn_block: f32, row_h: f32) -> BottomLayout {
    let btn_y = (bottom - btn_block).max(top);
    let info_y = btn_y - sc(INFO_H) - sc(2.0);
    if info_y - sc(2.0) - top >= row_h {
        BottomLayout {
            btn_y,
            info_y: Some(info_y),
            list_bottom: info_y - sc(2.0),
        }
    } else {
        BottomLayout {
            btn_y,
            info_y: None,
            list_bottom: (btn_y - sc(2.0)).max(top),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_buttons(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    y: f32,
    lay: &BtnLayout,
    id: ConnHost,
    view: &mut ConnView,
    cx: &ListCtx,
    buttons: &[Btn],
    active: bool,
    modal: bool,
    out: &mut Painted,
) {
    let mut clicked = None;
    let slot_rect = |i: usize| {
        let (dx, row) = lay.slots[i];
        Rect::from_min_size(
            pos2(
                inner.min.x + dx,
                y + row as f32 * (sc(BTN_H) + sc(BTN_ROW_GAP)),
            ),
            vec2(lay.widths[i], sc(BTN_H)),
        )
    };
    for (i, b) in buttons.iter().enumerate().take(lay.inline) {
        let r = slot_rect(i);
        let keyboard = active && view.focus == crate::connview::Focus::Buttons(i);
        if crate::view::ui::button(
            ui,
            p,
            r,
            Id::unique(("conn-btn", id, i)),
            &b.label,
            ButtonLook::PLAIN
                .danger(b.danger)
                .focus(keyboard)
                .enabled(b.enabled)
                .primary(b.primary)
                .live(!modal),
        ) {
            clicked = Some(b.act);
        }
        // A disabled button says why.
        if let Some(tip) = b.tip.clone().filter(|_| !b.enabled && !modal) {
            ui.interact(r, Id::unique(("conn-btn-tip", id, i)), Sense::hover())
                .on_hover_t(tip);
        }
    }
    if lay.inline < buttons.len() {
        let hidden = &buttons[lay.inline..];
        let keyboard =
            active && matches!(view.focus, crate::connview::Focus::Buttons(i) if i >= lay.inline);
        let r = slot_rect(lay.inline);
        if let Some(act) = paint_more(ui, p, r, id, hidden, keyboard, modal, &mut view.more_open) {
            clicked = Some(act);
        }
    }
    if let Some(act) = clicked
        && let Some(c) = view.activate(act, cx)
    {
        out.cmds.push(c);
    }
}

/// The button "⋯" at `r` and its menu with the `hidden` buttons; returns the one chosen. `open`: the keyboard
/// asked for the menu.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_more(
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    id: ConnHost,
    hidden: &[Btn],
    keyboard: bool,
    modal: bool,
    open: &mut bool,
) -> Option<BtnAct> {
    let resp = ui.interact(
        r,
        Id::unique(("conn-btn-more", id)),
        if modal { Sense::hover() } else { Sense::CLICK },
    );
    let open_now = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let fill = if (resp.hovered() && !modal) || open_now {
        BTN_HOVER.c()
    } else {
        BTN.c()
    };
    p.rect_filled(r, style::round(style::RADIUS_SM), fill);
    if keyboard {
        p.rect_stroke(
            r,
            style::round(style::RADIUS_SM),
            Stroke::new(1.5, ACCENT.c()),
            StrokeKind::Outside,
        );
    }
    let any = hidden.iter().any(|b| b.enabled);
    crate::tiles::paint_icon(
        p,
        Rect::from_center_size(r.center(), vec2(sc(14.0), sc(14.0))),
        crate::tiles::Icon::More,
        if any { TEXT.c() } else { MUTED.c() },
    );
    let resp = resp.on_hover_t(t::conn::tip_more_actions());
    if std::mem::take(open) && !modal {
        egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
    }
    let mut chosen = None;
    if !modal {
        egui::Popup::menu(&resp).show(|ui| {
            for b in hidden {
                let item = ui.add_enabled(b.enabled, tangram_i18n_egui::button(b.label.clone()));
                if let Some(tip) = b.tip.clone().filter(|_| !b.enabled) {
                    item.clone().on_disabled_hover_t(tip);
                }
                if item.clicked() {
                    chosen = Some(b.act);
                    ui.close();
                }
            }
        });
    }
    chosen
}

/// What the code that paints one row of the list needs to know about it.
struct RowEnv<'a> {
    lp: &'a egui::Painter,
    r: Rect,
    resp: &'a egui::Response,
    idx: usize,
    double: bool,
}

/// The wheel over the list and keeping the selected row in view (`rows`: row height, number of
/// rows, rows visible).
fn scroll_list(
    ui: &egui::Ui,
    view: &mut ConnView,
    list: Rect,
    rows: (f32, usize, usize),
    modal: bool,
) {
    let (row_h, n, visible) = rows;
    let si = view.section as usize;
    let sel = view.selected();
    // Mouse wheel over the list.
    if !modal && ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| list.contains(pos))) {
        let delta = ui.input(|i| i.smooth_scroll_delta.y);
        if delta != 0.0 {
            let rows = (delta / row_h).round() as isize;
            let rows = if rows == 0 {
                delta.signum() as isize
            } else {
                rows
            };
            let first = view.scroll[si] as isize - rows;
            view.scroll[si] = first.clamp(0, n.saturating_sub(visible) as isize) as usize;
            view.reveal = false;
        }
    }
    if view.reveal {
        view.reveal = false;
        if sel < view.scroll[si] {
            view.scroll[si] = sel;
        } else if sel >= view.scroll[si] + visible {
            view.scroll[si] = sel + 1 - visible;
        }
    }
    view.scroll[si] = view.scroll[si].min(n.saturating_sub(visible));
}

/// A session row of "Offen": a click attaches a new block or goes to the open one; the context
/// menu ends the session.
fn open_session_row(
    env: &RowEnv,
    view: &mut ConnView,
    cx: &ListCtx,
    out: &mut Painted,
    (c, si): (usize, usize),
    selected: bool,
) {
    if let Some(row) = cx.open.get(c)
        && let Some(sess) = row.children.get(si)
    {
        if let Some(tip) = paint_session_row(env.lp, env.r, sess, selected) {
            env.resp.clone().on_hover_t(tip);
        }
        // A click acts at once: attaches a new block, or goes to the open one.
        if env.resp.clicked()
            && let Some(cmd) = ConnView::session_cmd(row, sess)
        {
            out.cmds.push(cmd);
        }
        let mut ask = None;
        crate::menu::context_menu(env.resp, |ui| {
            if ui.button_t(t::conn::menu_end_session()).clicked()
                && let Target::Ssh {
                    name,
                    key: Some(key),
                } = &row.target
            {
                ask = Some(Confirm::end_session(name, key, &sess.id, sess.text()));
                ui.close();
            }
        });
        if ask.is_some() {
            view.select_open(env.idx, cx);
            view.confirm = ask;
        }
    }
}

/// A tag section of "Verwalten": the row and its context menu (open all, fold).
fn tag_row(
    env: &RowEnv,
    view: &mut ConnView,
    cx: &ListCtx,
    out: &mut Painted,
    tag: (&String, Option<&str>),
    shape: (usize, bool, usize),
    (chosen, group_folded_now): (bool, bool),
) {
    let (name, file) = tag;
    let (count, folded, depth) = shape;
    let picked_in = if folded {
        view.tag_picked(name, file, cx)
    } else {
        0
    };
    let tr = Rect::from_min_max(
        env.r.min + vec2(sc(GROUP_INDENT) * depth as f32, 0.0),
        env.r.max,
    );
    paint_tag_row(env.lp, tr, name, (count, picked_in), folded, chosen);
    if env.double && !group_folded_now {
        view.toggle_tag(name, file);
    }
    let mut act = None;
    crate::menu::context_menu(env.resp, |ui| {
        if ui.button_t(t::conn::menu_open_all()).clicked() {
            act = Some(BtnAct::OpenAll);
            ui.close();
        }
        let fold = if folded {
            t::conn::menu_unfold()
        } else {
            t::conn::menu_fold()
        };
        if ui.button_t(fold).clicked() {
            act = Some(BtnAct::ToggleTag);
            ui.close();
        }
    });
    if let Some(a) = act {
        view.manage_sel = env.idx;
        if let Some(c) = view.activate(a, cx) {
            out.cmds.push(c);
        }
    }
}

/// The head row of a linked file in "Verwalten": the row and its context menu (fold, manage).
fn file_row(
    env: &RowEnv,
    view: &mut ConnView,
    cx: &ListCtx,
    out: &mut Painted,
    f: &str,
    shape: (usize, bool),
    chosen: bool,
) {
    let (count, folded) = shape;
    let heads = view.heads(cx);
    if let Some(head) = heads.iter().find(|h| h.id == f) {
        let picked_in = if folded { view.file_picked(f, cx) } else { 0 };
        paint_file_row(env.lp, env.r, head, (count, picked_in), folded, chosen);
        env.resp.clone().on_hover_t(file_tip(head));
    }
    let mut act = None;
    crate::menu::context_menu(env.resp, |ui| {
        let fold = if folded {
            t::conn::menu_unfold()
        } else {
            t::conn::menu_fold()
        };
        for (label, a) in [
            (fold, BtnAct::ToggleFile),
            (t::linked::btn_manage_files(), BtnAct::ManageFiles),
        ] {
            if ui.button_t(label).clicked() {
                act = Some(a);
                ui.close();
            }
        }
    });
    if let Some(a) = act {
        view.manage_sel = env.idx;
        if let Some(c) = view.activate(a, cx) {
            out.cmds.push(c);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_list(
    ui: &egui::Ui,
    p: &egui::Painter,
    list: Rect,
    id: ConnHost,
    view: &mut ConnView,
    cx: &ListCtx,
    modal: bool,
    now: Instant,
    out: &mut Painted,
) {
    let section = view.section;
    let row_h = match section {
        Section::Open => sc(OPEN_ROW_H),
        Section::Manage | Section::Secrets => sc(MANAGE_ROW_H),
    };
    let items = if section == Section::Open {
        view.items(cx)
    } else {
        Vec::new()
    };
    let mrows = if section == Section::Manage {
        view.manage_rows(cx)
    } else {
        Vec::new()
    };
    let n = view.len(cx);
    let visible = ((list.height() / row_h).floor() as usize).max(1);
    let si = section as usize;
    let sel = view.selected();
    scroll_list(ui, view, list, (row_h, n, visible), modal);
    let first = view.scroll[si];

    let lp = p.with_clip_rect(list);
    if n == 0 {
        let text = match section {
            Section::Open => t::conn::list_empty_open(),
            Section::Manage if view.search.is_empty() => t::conn::list_empty_manage(),
            Section::Manage => t::conn::list_nothing_found(),
            Section::Secrets => Text::data(String::new()),
        };
        let g = lp.layout_t(
            text,
            font(13.0),
            DIM.c(),
            (list.width() - sc(16.0)).max(40.0),
        );
        lp.galley(list.min + vec2(sc(8.0), sc(6.0)), g, DIM.c());
        return;
    }
    let mut want_tick = false;
    for (row, idx) in (first..n).take(visible + 1).enumerate() {
        let r = Rect::from_min_size(
            pos2(list.min.x, list.min.y + row as f32 * row_h),
            vec2(list.width(), row_h),
        );
        if r.min.y >= list.max.y {
            break;
        }
        let resp = ui.interact(
            r.intersect(list),
            Id::unique(("conn-row", id, si, idx)),
            if modal { Sense::hover() } else { Sense::CLICK },
        );
        // In "Verwalten" every chosen connection is marked; with several the keyboard position has a frame.
        let chosen = match section {
            Section::Manage => view.row_picked(&mrows, idx, cx),
            Section::Open | Section::Secrets => idx == sel,
        };
        if chosen {
            lp.rect_filled(r, style::round(style::RADIUS_SM), SELECTED);
        } else if resp.hovered() && !modal {
            lp.rect_filled(r, style::round(style::RADIUS_SM), HOVER);
        }
        if section == Section::Manage && idx == sel && !view.picked.is_empty() {
            multi_ui::paint_cursor_frame(&lp, r);
        }
        // With several chosen, a row of a connection has a check box (its own click).
        let check_now = (section == Section::Manage && view.is_multi() && !modal)
            .then(|| multi_ui::check_hit(ui, &mrows, idx, r.intersect(list), id))
            .flatten()
            .is_some_and(|h| h.clicked());
        if check_now {
            view.click_check(idx, cx);
            view.focus = crate::connview::Focus::List;
            view.info = None;
        }
        // The fold triangle of a connection with a tree has its own click (it lies over the row's).
        let fold_hit = match section {
            Section::Open => match items.get(idx) {
                Some(&OpenItem::Conn(c)) => cx.open.get(c).filter(|r| !r.children.is_empty()),
                _ => None,
            },
            Section::Manage | Section::Secrets => None,
        }
        .and_then(|r| row_key(r).cloned())
        .map(|k| {
            let hit = Rect::from_min_size(r.min, vec2(sc(FOLD_W), r.height())).intersect(list);
            (
                k,
                ui.interact(hit, Id::unique(("conn-fold", id, idx)), Sense::CLICK),
            )
        });
        // A tag section of "Verwalten" folds with a click on its triangle.
        let tag_hit = match mrows.get(idx) {
            Some(MRow::Tag {
                name, file, depth, ..
            }) => {
                let indent = sc(GROUP_INDENT) * *depth as f32;
                let hit = Rect::from_min_size(
                    r.min + vec2(indent, 0.0),
                    vec2(sc(FOLD_W) + sc(10.0), r.height()),
                )
                .intersect(list);
                Some((
                    (name.clone(), file.clone()),
                    ui.interact(hit, Id::unique(("conn-gfold", id, idx)), Sense::CLICK),
                ))
            }
            _ => None,
        };
        // The head of the block of a linked file folds with a click anywhere on it.
        let file_now = match mrows.get(idx) {
            Some(MRow::File { id: f, .. }) if resp.clicked() && !check_now => Some(f.clone()),
            _ => None,
        };
        if let Some(f) = &file_now
            && let Some(c) = view.toggle_file(f, cx)
        {
            out.cmds.push(c);
        }
        let group_folded_now =
            tag_hit.as_ref().is_some_and(|(_, h)| h.clicked()) || file_now.is_some();
        if let Some(((name, file), h)) = &tag_hit
            && h.clicked()
        {
            view.toggle_tag(name, file.as_deref());
        }
        let folded_now = group_folded_now || fold_hit.as_ref().is_some_and(|(_, h)| h.clicked());
        if let Some((k, _)) = fold_hit
            && !group_folded_now
            && folded_now
        {
            view.toggle_fold(&k);
        }
        // A right click selects the row, so it is clear what the menu is about.
        if (resp.clicked() || resp.secondary_clicked()) && !folded_now && !check_now {
            view.focus = crate::connview::Focus::List;
            match section {
                Section::Open => view.select_open(idx, cx),
                Section::Manage if resp.secondary_clicked() => view.right_click_manage(idx, cx),
                Section::Manage => {
                    // Ctrl adds or takes out, Shift chooses a range (like the Explorer).
                    let m = ui.input(|i| i.modifiers);
                    view.click_manage(idx, m.ctrl || m.command, m.shift, cx);
                }
                Section::Secrets => {}
            }
            view.info = None;
        }
        let double = resp.double_clicked();
        let env = RowEnv {
            lp: &lp,
            r,
            resp: &resp,
            idx,
            double,
        };
        // The command chosen in the context menu of the row (it acts on the selected row).
        let mut menu_act: Option<BtnAct> = None;
        match section {
            Section::Open => match items.get(idx).copied() {
                Some(OpenItem::Conn(c)) => {
                    if let Some(row) = cx.open.get(c) {
                        let folded = row_key(row).is_some_and(|k| view.folded.contains(k));
                        let last = cx.last_of(row);
                        let (tick, cut, last_at) =
                            paint_open_row(&lp, r, row, now, folded, idx == sel, last);
                        want_tick |= tick;
                        menu_act = connection_menu(&resp, row, last.is_some(), out);
                        if cut || row.ended > 0 {
                            resp.on_hover_t(row_tooltip(row));
                        }
                        if double && !folded_now {
                            out.cmds.push(ConnCmd::OpenBlock(row.target.clone()));
                        }
                        if let (Some(at), Some(l), Target::Ssh { name, .. }) =
                            (last_at, last, &row.target)
                        {
                            let hit_id = Id::unique(("conn-last", id, idx));
                            last_hit(ui, at.intersect(list), hit_id, name, l, modal, out);
                        }
                    }
                }
                Some(OpenItem::Session(c, si)) => {
                    open_session_row(&env, view, cx, out, (c, si), idx == sel);
                }
                None => {}
            },
            Section::Secrets => {}
            Section::Manage => match mrows.get(idx) {
                Some(MRow::Entry { idx: i, depth }) => {
                    if let Some(item) = cx.manage.get(*i) {
                        let check = view.is_multi().then_some(chosen);
                        let last = (item.entry.kind == ConnectionKind::Ssh)
                            .then(|| cx.last.get(&name_key(&item.entry.id)))
                            .flatten();
                        let state = (chosen, check);
                        let (tip, last_at) =
                            paint_manage_row(ui, &lp, r, item, *depth, id, idx, state, last);
                        menu_act = if view.is_multi() && chosen {
                            multi_ui::multi_menu(&resp, &view.buttons(cx))
                        } else {
                            manage_menu(&resp, item, cx.connections, last.is_some(), out)
                        };
                        // A session of PuTTY or SuperPuTTY: what connecting to it leaves out.
                        if let Some(text) = crate::connview::unused_tip(&item.unused) {
                            resp.clone().on_hover_t(text);
                        }
                        if let Some(tip) = tip {
                            tip.on_hover_t(chip_tip(&item.entry, cx.connections));
                        }
                        if double && let Some(t) = item.target() {
                            out.cmds.push(ConnCmd::OpenBlock(t));
                        }
                        if let (Some(at), Some(l)) = (last_at, last) {
                            let hit_id = Id::unique(("conn-last", id, idx));
                            let name = &item.entry.id;
                            last_hit(ui, at.intersect(list), hit_id, name, l, modal, out);
                        }
                    }
                }
                Some(MRow::Tag {
                    name,
                    count,
                    folded,
                    file,
                    depth,
                }) => {
                    tag_row(
                        &env,
                        view,
                        cx,
                        out,
                        (name, file.as_deref()),
                        (*count, *folded, *depth),
                        (chosen, group_folded_now),
                    );
                }
                Some(MRow::File {
                    id: f,
                    count,
                    folded,
                }) => {
                    file_row(&env, view, cx, out, f, (*count, *folded), chosen);
                }
                None => {}
            },
        }
        if let Some(a) = menu_act {
            match section {
                Section::Open => view.select_open(idx, cx),
                // The menu of a chosen row acts on all chosen ones: the selection stays.
                Section::Manage => view.manage_sel = idx,
                Section::Secrets => {}
            }
            if let Some(c) = view.activate(a, cx) {
                out.cmds.push(c);
            }
        }
    }
    paint_scroll_thumb(&lp, list, n, visible, first);
    if want_tick {
        // Durations show seconds: look again in a second (only while this block is drawn).
        out.wait = Some(Duration::from_secs(1));
    }
}

/// The scroll bar at the right edge of `list` when not everything fits (`n` rows, `visible` of them
/// shown, starting at `first`). Shared by the lists and the import preview.
pub(super) fn paint_scroll_thumb(
    p: &egui::Painter,
    list: Rect,
    n: usize,
    visible: usize,
    first: usize,
) {
    if n > visible {
        ScrollBar::new(
            scrollbar::track(list),
            visible as f32,
            n as f32,
            first as f32,
            (n - visible) as f32,
        )
        .paint(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_never_cover_the_tabs() {
        // Plenty of room: list, info line and buttons one below the other.
        let l = bottom_layout(50.0, 400.0, 28.0, 28.0);
        assert_eq!(l.btn_y, 372.0);
        assert!(l.info_y.is_some());
        assert!(l.list_bottom <= l.info_y.unwrap());
        // Short: the info line goes first, the list keeps its row.
        let l = bottom_layout(50.0, 120.0, 28.0, 28.0);
        assert!(l.info_y.is_none());
        assert!(l.list_bottom - 50.0 >= 28.0 && l.list_bottom <= l.btn_y);
        // Very short: no list, but buttons start below the tabs, never above `top`.
        let l = bottom_layout(50.0, 70.0, 62.0, 28.0);
        assert_eq!(l.btn_y, 50.0);
        assert!(l.info_y.is_none() && l.list_bottom - 50.0 < 28.0);
    }

    #[test]
    fn scrolls_only_when_list_row_and_buttons_do_not_fit() {
        let (btn, row) = (28.0, 28.0);
        let need = scroll_threshold(btn, row);
        // The fixed layout keeps one list row above the buttons exactly down to the threshold.
        let l = bottom_layout(50.0, 50.0 + need, btn, row);
        assert!(l.list_bottom - 50.0 >= row && l.list_bottom <= l.btn_y);
        // Just below it the content scrolls instead.
        assert!(need - 1.0 < scroll_threshold(btn, row));
        assert!(scroll_threshold(62.0, row) > need);
    }
}
