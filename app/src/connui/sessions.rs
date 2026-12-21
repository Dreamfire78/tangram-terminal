//! The list of sessions of a connection ("Sitzungen") and the question for the tab a block opens in.

use super::*;

/// Height of a row of the list of sessions.
const SESSIONS_ROW_H: f32 = 30.0;

/// The list of the durable sessions of one connection over the block (`sesslist.rs`): one row per session with
/// the title, the user it runs as, "offen"/"angehängt" and the start time; below it the buttons "In neuem Block
/// öffnen" (or "Zum Block"), "Beenden …", "Alle beenden …" and "Schließen". Over a question it takes no input.
pub(super) fn paint_sessions(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    id: ConnHost,
    view: &mut ConnView,
    out: &mut Painted,
) {
    let asking = view.confirm.is_some();
    let Some(panel) = view.sessions.as_mut() else {
        return;
    };
    p.rect_filled(body, 0.0, Tok(AppColor::DimOverlay));
    let backdrop = ui.interact(body, Id::unique(("conn-sessions-modal", id)), Sense::CLICK);
    let row_h = sc(SESSIONS_ROW_H);
    let title_h = sc(BTN_H) + sc(6.0);
    let footer_h = sc(BTN_H) + sc(20.0);
    let want = vec2(
        (body.width() - 24.0).clamp(240.0, 620.0),
        title_h + footer_h + row_h * panel.rows.len().max(1) as f32 + sc(8.0),
    );
    let placed = crate::fit::place(body, body, want, crate::fit::HAlign::Center, 24.0);
    let rect = placed.rect;
    let pp = p.with_clip_rect(rect);
    pp.rect_filled(rect, style::round(style::RADIUS), PANEL);
    pp.rect_stroke(
        rect,
        style::round(style::RADIUS),
        Stroke::new(1.0, ACCENT),
        StrokeKind::Inside,
    );
    pp.text_t(
        pos2(rect.min.x + sc(14.0), rect.min.y + title_h / 2.0 + sc(3.0)),
        Align2::LEFT_CENTER,
        panel.title(),
        font(14.0),
        TEXT.c(),
    );
    let list = Rect::from_min_max(
        pos2(rect.min.x + sc(4.0), rect.min.y + title_h + sc(4.0)),
        pos2(rect.max.x - sc(4.0), rect.max.y - footer_h),
    );
    let visible = ((list.height() / row_h).floor() as usize).max(1);
    let n = panel.rows.len();
    if panel.cursor < panel.first {
        panel.first = panel.cursor;
    } else if panel.cursor >= panel.first + visible {
        panel.first = panel.cursor + 1 - visible;
    }
    panel.first = panel.first.min(n.saturating_sub(visible));
    let lp = pp.with_clip_rect(list);
    let mut on_row = false;
    for (k, row) in panel
        .rows
        .iter()
        .enumerate()
        .skip(panel.first)
        .take(visible)
    {
        let r = Rect::from_min_size(
            pos2(list.min.x, list.min.y + (k - panel.first) as f32 * row_h),
            vec2(list.width(), row_h),
        );
        let resp = ui.interact(
            r,
            Id::unique(("conn-session-row", id, k)),
            if asking { Sense::hover() } else { Sense::CLICK },
        );
        on_row |= resp.hovered();
        if k == panel.cursor {
            lp.rect_filled(r, style::round(style::RADIUS_SM), SELECTED);
        } else if resp.hovered() && !asking {
            lp.rect_filled(r, style::round(style::RADIUS_SM), HOVER);
        }
        if resp.clicked() {
            panel.cursor = k;
        }
        if resp.double_clicked() {
            panel.cursor = k;
            if let Some(c) = panel.open_cmd() {
                out.cmds.push(c);
                view.sessions = None;
                return;
            }
        }
        let cy = r.center().y;
        let mut right = r.max.x - sc(10.0);
        let dim = if k == panel.cursor {
            DIM_SELECTED.c()
        } else {
            DIM.c()
        };
        let g = lp.layout_no_wrap_t(row.started.clone(), font(12.0), dim);
        lp.galley(
            pos2(right - g.size().x, cy - g.size().y / 2.0),
            g.clone(),
            dim,
        );
        right -= g.size().x + sc(10.0);
        let mark = if row.row.open {
            Some(t::conn::chip_open())
        } else if row.attached {
            Some(t::conn::sessions_attached())
        } else {
            None
        };
        if let Some(m) = mark {
            let chip = style::paint_chip_right(&lp, right, cy, &m, Tone::Info);
            right = chip.min.x - sc(8.0);
        }
        if let Some((text, tone)) = crate::run_as_ui::chip_for(row.row.run_as.as_ref()) {
            let chip = style::paint_chip_right(&lp, right, cy, &text, tone);
            right = chip.min.x - sc(8.0);
        }
        let title_x = r.min.x + sc(10.0);
        let clip = Rect::from_min_max(pos2(title_x, r.min.y), pos2(right.max(title_x), r.max.y));
        lp.with_clip_rect(clip.intersect(r)).text_t(
            pos2(title_x, cy),
            Align2::LEFT_CENTER,
            row.row.text(),
            font(13.5),
            if row.row.ended { MUTED.c() } else { TEXT.c() },
        );
    }
    // The buttons.
    let open_label = if panel.selected().is_some_and(|r| r.row.open) {
        t::conn::btn_to_block()
    } else {
        t::conn::btn_open_block()
    };
    let acts = [
        (PanelAct::Open, open_label),
        (PanelAct::End, t::conn::menu_end_session()),
        (PanelAct::EndAll, t::conn::panel_end_all()),
        (PanelAct::Close, t::conn::btn_close()),
    ];
    let mut x = rect.min.x + sc(14.0);
    let y = rect.max.y - footer_h + sc(10.0);
    let mut chosen = None;
    for (j, (act, label)) in acts.iter().enumerate() {
        let w = text_width(&pp, &label.resolve(), 13.0) + sc(30.0);
        let r = Rect::from_min_size(pos2(x, y), vec2(w, sc(BTN_H)));
        x += w + sc(8.0);
        if crate::view::ui::button(
            ui,
            &pp,
            r,
            Id::unique(("conn-sessions-btn", id, j)),
            label,
            ButtonLook::PLAIN.enabled(panel.enabled(*act)).live(!asking),
        ) {
            chosen = Some(*act);
        }
    }
    if asking {
        return;
    }
    if let Some(a) = chosen
        && let Some(c) = view.panel_act(a)
    {
        out.cmds.push(c);
        return;
    }
    // A click beside the list closes it.
    if backdrop.clicked() && !on_row {
        let inside = ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| rect.contains(pos));
        if !inside {
            view.sessions = None;
        }
    }
}

/// The choice of a tab in a detached connections block: the list of the picker (`picker.rs`: rows,
/// group headers per window, colours, scrolling) over the block. A click on a row chooses, a click beside it or Esc
/// cancels.
pub(super) fn paint_tab_choice(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    id: ConnHost,
    view: &mut ConnView,
    out: &mut Painted,
) {
    let Some(c) = view.tab_choice.as_mut() else {
        return;
    };
    match paint_choice(ui, p, body, Id::unique(id), c) {
        ChoicePainted::Chosen(t) => {
            if let Some(cmd) = view.tab_chosen(t) {
                out.cmds.push(cmd);
            }
        }
        ChoicePainted::Cancelled => view.tab_choice = None,
        ChoicePainted::Open => {}
    }
}

/// What the painted choice of a tab did this frame.
pub(crate) enum ChoicePainted {
    Open,
    Chosen(TabDest),
    /// A click beside the list.
    Cancelled,
}

/// The list of the choice of a tab over `body` (see [`paint_tab_choice`]); also used by the question in which
/// tab a new block opens (`opening.rs`).
pub(crate) fn paint_choice(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    id: Id,
    c: &mut crate::tabchoice::TabChoice,
) -> ChoicePainted {
    use crate::picker::{HEADER_ROW_H, ROW_H};
    p.rect_filled(body, 0.0, Tok(AppColor::DimOverlay));
    let backdrop = ui.interact(body, Id::unique(("conn-tabs-modal", id)), Sense::CLICK);
    // Rows: a header before each window, then its tabs.
    let mut rows: Vec<Option<usize>> = Vec::new();
    let mut last = None;
    for (i, t) in c.tabs.iter().enumerate() {
        if last != Some(t.window) {
            rows.push(None);
            last = Some(t.window);
        }
        rows.push(Some(i));
    }
    let heights: Vec<f32> = rows
        .iter()
        .map(|r| if r.is_some() { ROW_H } else { HEADER_ROW_H })
        .collect();
    let title_h = ROW_H + sc(6.0);
    let chrome = title_h + sc(14.0);
    let want = vec2(
        (body.width() - 24.0).clamp(200.0, 420.0),
        chrome + heights.iter().sum::<f32>(),
    );
    let placed = crate::fit::place(body, body, want, crate::fit::HAlign::Center, 24.0);
    let rect = placed.rect;
    let avail = (rect.height() - chrome).max(0.0);
    let sel_row = rows.iter().position(|r| *r == Some(c.cursor)).unwrap_or(0);
    c.first = crate::fit::first_row(&heights, c.first, sel_row, avail, true);
    let p = p.with_clip_rect(rect);
    p.rect_filled(rect, style::round(style::RADIUS), PANEL);
    p.rect_stroke(
        rect,
        style::round(style::RADIUS),
        Stroke::new(1.0, Tok(AppColor::MenuBorder)),
        StrokeKind::Inside,
    );
    p.text_t(
        pos2(rect.min.x + sc(14.0), rect.min.y + sc(6.0) + ROW_H / 2.0),
        Align2::LEFT_CENTER,
        match &c.what {
            OpenWhat::All { targets } => {
                t::conn::many_choice_title(targets.len(), Key::Enter.label(), Key::Escape.label())
            }
            _ => t::conn::tab_choice_title(Key::Enter.label(), Key::Escape.label()),
        },
        font(13.0),
        TEXT.c(),
    );
    let small = font(11.5);
    let mut y = rect.min.y + title_h + sc(6.0);
    let mut chosen = None;
    let mut on_row = false;
    for (k, row) in rows.iter().enumerate().skip(c.first) {
        let h = heights[k];
        if y + h > rect.max.y - sc(6.0) {
            break;
        }
        match *row {
            None => {
                let label = rows
                    .get(k + 1)
                    .copied()
                    .flatten()
                    .and_then(|i| c.tabs.get(i))
                    .map(|t| t.window_label())
                    .unwrap_or_else(|| Text::data(String::new()));
                crate::icons::paint(
                    &p,
                    "window-maximize",
                    pos2(rect.min.x + sc(18.0), y + h / 2.0 + sc(1.0)),
                    11.0,
                    MUTED.c(),
                );
                p.text_t(
                    pos2(rect.min.x + sc(32.0), y + h / 2.0 + sc(1.0)),
                    Align2::LEFT_CENTER,
                    label,
                    small.clone(),
                    MUTED.c(),
                );
            }
            Some(i) => {
                let r = Rect::from_min_size(
                    pos2(rect.min.x + sc(4.0), y),
                    vec2(rect.width() - sc(8.0), h),
                );
                let resp = ui.interact(r, Id::unique(("conn-tab-row", id, k)), Sense::CLICK);
                if i == c.cursor {
                    p.rect_filled(r, style::round(style::RADIUS_SM), SELECTED);
                } else if resp.hovered() {
                    p.rect_filled(r, style::round(style::RADIUS_SM), HOVER);
                }
                if let Some(t) = c.tabs.get(i) {
                    p.text_t(
                        r.left_center() + vec2(sc(36.0), 0.0),
                        Align2::LEFT_CENTER,
                        if t.tab.is_none() {
                            t::conn::tab_new()
                        } else {
                            Text::data(t.tab_label.clone())
                        },
                        font(13.0),
                        TEXT.c(),
                    );
                    if t.active {
                        p.text_t(
                            r.right_center() - vec2(sc(8.0), 0.0),
                            Align2::RIGHT_CENTER,
                            t::conn::tab_active(),
                            small.clone(),
                            if i == c.cursor {
                                DIM_SELECTED.c()
                            } else {
                                MUTED.c()
                            },
                        );
                    }
                    if resp.clicked() {
                        chosen = Some(t.clone());
                    }
                }
                on_row |= resp.hovered();
            }
        }
        y += h;
    }
    if let Some(t) = chosen {
        return ChoicePainted::Chosen(t);
    }
    if backdrop.clicked() && !on_row {
        let inside = ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| rect.contains(pos));
        if !inside {
            return ChoicePainted::Cancelled;
        }
    }
    ChoicePainted::Open
}
