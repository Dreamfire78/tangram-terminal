//! Drawing the connections block: tabs, view switch, search field and the body of the current view
//! (`paint`); the list, the form and the confirmation question are in their own files.

use super::*;

/// "Importieren …": PuTTY and SuperPuTTY are looked for; with one of them there the choice where
/// from, else at once the file dialog; its answer becomes the preview.
fn drive_import(ui: &egui::Ui, view: &mut ConnView, cx: &ListCtx) {
    if matches!(view.import, Some(crate::connview::ImportState::Start)) {
        let ctx = ui.ctx().clone();
        view.import = Some(crate::connview::ImportState::Probing(
            crate::connview::start_probe(cx.superputty_folder.to_owned(), move || {
                ctx.request_repaint()
            }),
        ));
    }
    view.poll_import(cx.connections);
    if matches!(view.import, Some(crate::connview::ImportState::PickFile)) {
        let ctx = ui.ctx().clone();
        view.import = Some(crate::connview::ImportState::Waiting(
            crate::connview::start_import(move || ctx.request_repaint()),
        ));
    }
}

/// The section tabs; returns the x right of the last one.
#[allow(clippy::too_many_arguments)]
fn paint_tabs(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    id: ConnHost,
    view: &mut ConnView,
    cx: &ListCtx,
    modal: bool,
    out: &mut Painted,
) -> f32 {
    let mut x = inner.min.x;
    // "Verwalten" first, then "Offen".
    let mut full = vec![
        t::conn::tab_manage(cx.manage.len()).resolve(),
        t::conn::tab_open(cx.open.len()).resolve(),
    ];
    let mut short = vec![
        t::conn::tab_manage_short().resolve(),
        t::conn::tab_open_short().resolve(),
    ];
    let mut kinds = vec![Section::Manage, Section::Open];
    if !view.no_secrets_tab {
        full.push(t::conn::tab_secrets().resolve());
        short.push(t::conn::tab_secrets().resolve());
        kinds.push(Section::Secrets);
    }
    let measure =
        |set: &[String]| -> Vec<f32> { set.iter().map(|t| text_width(p, t, 14.0)).collect() };
    let (use_short, tab_pad, tabs_fit) =
        tab_variant(&measure(&full), &measure(&short), inner.width());
    let labels = if use_short { short } else { full };
    let sections: Vec<(Section, &String)> = kinds.iter().copied().zip(labels.iter()).collect();
    let mut tab_w: Vec<f32> = labels
        .iter()
        .map(|l| text_width(p, l, 14.0) + tab_pad)
        .collect();
    if !tabs_fit {
        // Even the short form is too wide: the tabs shrink in proportion, labels get "…".
        let gaps = sc(TAB_GAP) * (tab_w.len() - 1) as f32;
        let k = ((inner.width() - gaps) / tab_w.iter().sum::<f32>()).clamp(0.1, 1.0);
        for w in &mut tab_w {
            *w *= k;
        }
    }
    for (i, (section, label)) in sections.into_iter().enumerate() {
        let w = tab_w[i];
        let shown = crate::view::status::ellipsize(label, w - tab_pad.min(10.0), &|t| {
            text_width(p, t, 14.0)
        });
        let r = Rect::from_min_size(pos2(x, inner.min.y), vec2(w, sc(TAB_H)));
        x += w + sc(TAB_GAP);
        let resp = ui.interact(
            r,
            Id::unique(("conn-tab", id, section as u8)),
            if modal { Sense::hover() } else { Sense::CLICK },
        );
        let current = view.section == section;
        if current {
            p.rect_filled(r, style::round(style::RADIUS_SM), SELECTED);
        } else if resp.hovered() && !modal {
            p.rect_filled(r, style::round(style::RADIUS_SM), HOVER);
        }
        p.with_clip_rect(r).text_t(
            r.center(),
            Align2::CENTER_CENTER,
            Text::data(shown),
            font(14.0),
            if current { TEXT.c() } else { DIM.c() },
        );
        if resp.clicked()
            && let Some(c) = view.set_section(section)
        {
            out.cmds.push(c);
        }
    }
    x
}

/// Key hint: only where it fits right of the tabs (up to `x`), never over them.
fn paint_key_hint(p: &egui::Painter, view: &ConnView, inner: Rect, x: f32) {
    // With several chosen Enter does nothing: the hint names the keys for the selection instead.
    let hints = if view.multi_shown() {
        let toggle = tangram_config::KeyCombo {
            mods: tangram_config::Modifiers {
                ctrl: true,
                ..tangram_config::Modifiers::NONE
            },
            key: Key::Space,
        };
        [
            t::connmulti::hint_keys_long(Key::Delete.label(), Key::Escape.label(), toggle.label()),
            t::connmulti::hint_keys_short(Key::Delete.label(), Key::Escape.label()),
        ]
    } else {
        [
            t::conn::hint_keys_long(Key::Enter.label(), Key::Tab.label()),
            t::conn::hint_keys_short(Key::Enter.label()),
        ]
    };
    for hint in hints {
        let w = text_width(p, &hint.resolve(), 11.5);
        if inner.max.x - w >= x + sc(12.0) {
            p.text_t(
                pos2(inner.max.x, inner.min.y + sc(TAB_H) / 2.0),
                Align2::RIGHT_CENTER,
                hint,
                font(11.5),
                DIM.c(),
            );
            break;
        }
    }
}

/// The search field and the switch "Nach Tags gruppiert / Flache Liste" of "Verwalten" (the
/// keyboard goes to the field while it searches); returns the top of what is below them.
#[allow(clippy::too_many_arguments)]
fn paint_search(
    ui: &egui::Ui,
    p: &egui::Painter,
    (body, inner): (Rect, Rect),
    id: ConnHost,
    view: &mut ConnView,
    cx: &ListCtx,
    (active, modal): (bool, bool),
    out: &mut Painted,
) -> f32 {
    let mut top = inner.min.y + sc(TAB_H) + sc(6.0);
    if view.section == Section::Manage {
        // The switch "Nach Tags gruppiert / Flache Liste" right of the search field, as far as it fits.
        let flat = view.flat(cx);
        let switch = view_switch_layout(p, inner.width());
        let switch_w = switch.as_ref().map_or(0.0, |s| s.width + sc(6.0));
        if let Some(sw) = &switch {
            let sr = Rect::from_min_size(
                pos2(inner.max.x - sw.width, top),
                vec2(sw.width, sc(SEARCH_H)),
            );
            if let Some(to_flat) = paint_view_switch(ui, p, sr, id, sw, flat, modal)
                && let Some(c) = view.set_flat(to_flat, cx)
            {
                out.cmds.push(c);
            }
        }
        let r = Rect::from_min_size(
            pos2(inner.min.x, top),
            vec2(inner.width() - switch_w, sc(SEARCH_H)),
        );
        // egui's text field. Typing into the list also searches: the field then
        // takes the keyboard with the caret at the end.
        let sid = search_id(id);
        let owner = Id::unique(("conn-search", id));
        let mut wui = inputs::child_ui(ui, owner, r, body);
        let has = wui.memory(|m| m.has_focus(sid));
        let lists_keys = active && !view.is_modal() && view.focus == Focus::List;
        if lists_keys && !has && !view.search.is_empty() {
            inputs::caret_to_end(ui.ctx(), sid, &view.search);
        }
        let resp = wui.put(
            r,
            inputs::Field::new(
                sid,
                tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(&mut view.search).min_size(r.size()),
                    t::conn::search_hint(),
                ),
            ),
        );
        // Whether all of the text is marked (the next Ctrl+A then chooses the connections found).
        view.search_all_marked = resp.has_focus() && {
            let n = view.search.chars().count();
            egui::TextEdit::load_state(ui.ctx(), sid)
                .and_then(|st| st.cursor.char_range())
                .is_some_and(|r| {
                    let [a, b] = r.sorted_cursors();
                    n > 0 && a.index.0 == 0 && b.index.0 == n
                })
        };
        if resp.changed() {
            view.manage_sel = 0;
            view.focus = Focus::List;
        }
        let want = if !active || view.is_modal() {
            inputs::Want::Nothing
        } else if view.focus != Focus::List {
            if inputs::taken_by_pointer(&resp) {
                // Clicked into the field while the keyboard was on a button: back to the list.
                view.focus = Focus::List;
                inputs::Want::Keep
            } else {
                inputs::Want::Nothing
            }
        } else if view.search.is_empty() {
            inputs::Want::Keep
        } else {
            inputs::Want::Field(sid)
        };
        inputs::sync_focus(ui.ctx(), owner, &[sid], want);
        top += sc(SEARCH_H) + sc(6.0);
    } else {
        inputs::sync_focus(
            ui.ctx(),
            Id::unique(("conn-search", id)),
            &[search_id(id)],
            inputs::Want::Nothing,
        );
    }
    top
}

/// Draws the connections view into `body` and handles the mouse. The one drawing for the three
/// places: the block (`framed`: it fills its body), the status bar popup and the settings
/// section (the caller draws the background).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint(
    ui: &egui::Ui,
    body: Rect,
    id: ConnHost,
    view: &mut ConnView,
    cx: &ListCtx,
    active: bool,
    now: Instant,
    framed: bool,
) -> Painted {
    let mut out = Painted::default();
    let p = ui.painter_at(body);
    if framed {
        // A block body: translucent with the window background.
        p.rect_filled(
            body,
            style::round_bottom(style::RADIUS),
            crate::glass::bg(BG.c()),
        );
    }
    out.pressed = ui.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|pos| body.intersect(ui.clip_rect()).contains(pos))
    });
    let inner = body.shrink2(vec2(sc(12.0), sc(8.0)));
    drive_import(ui, view, cx);
    if view.import_choice().is_some() {
        inputs::sync_focus(
            ui.ctx(),
            Id::unique(("conn-search", id)),
            &[search_id(id)],
            inputs::Want::Nothing,
        );
        import_ui::paint_choice(ui, &p, inner, id, view, cx);
        return out;
    }
    if view.import_panel().is_some() {
        // The search field gives the keyboard back: the keys belong to the preview.
        inputs::sync_focus(
            ui.ctx(),
            Id::unique(("conn-search", id)),
            &[search_id(id)],
            inputs::Want::Nothing,
        );
        import_ui::paint(ui, &p, inner, id, view, &mut out);
        return out;
    }
    if view.form.is_some() {
        paint_form(ui, &p, inner, id, view, cx, active, &mut out);
        // The question "discard the changes?" over the form.
        if view.confirm.is_some() {
            paint_confirm(ui, &p, body, id, view, &mut out);
        }
        return out;
    }
    let modal = view.is_modal();
    view.clamp(cx);

    let x = paint_tabs(ui, &p, inner, id, view, cx, modal, &mut out);
    paint_key_hint(&p, view, inner, x);

    // Search field ("Verwalten").
    let top = paint_search(
        ui,
        &p,
        (body, inner),
        id,
        view,
        cx,
        (active, modal),
        &mut out,
    );

    if view.section == Section::Secrets && !modal {
        // The content is the settings section "Geheimnisse": the app draws it with egui's
        // widgets into this rectangle (it needs more than the lists' data).
        out.secrets = Some(Rect::from_min_max(pos2(inner.min.x, top), inner.max));
        return out;
    }

    // Bottom: buttons and the info line.
    let buttons = view.buttons(cx);
    let widths: Vec<f32> = buttons
        .iter()
        .map(|b| (text_width(&p, &b.label.resolve(), 13.0) + sc(26.0)).min(inner.width()))
        .collect();
    let lay_btn = button_layout(view.section, &widths, inner.width(), sc(BTN_GAP));
    view.inline_buttons = lay_btn.inline;
    let btn_rows = lay_btn.rows;
    let btn_block =
        btn_rows as f32 * sc(BTN_H) + btn_rows.saturating_sub(1) as f32 * sc(BTN_ROW_GAP);
    let row_h = match view.section {
        Section::Open => sc(OPEN_ROW_H),
        Section::Manage | Section::Secrets => sc(MANAGE_ROW_H),
    };
    let n_rows = view.len(cx);
    let has_info = view.info.is_some();
    let avail_h = inner.max.y - top;
    if avail_h < scroll_threshold(btn_block, row_h) {
        // Too low for one list row above the buttons: the part below the tabs scrolls as a whole,
        // so nothing (not the button row either) is out of reach.
        paint_scrolled(
            ui,
            Rect::from_min_max(pos2(inner.min.x, top), inner.max),
            id,
            view,
            cx,
            (n_rows, row_h, has_info),
            (&buttons, &widths),
            (active, modal, now),
            &mut out,
        );
    } else {
        let lay = bottom_layout(top, inner.max.y, btn_block, row_h);
        let btn_y = lay.btn_y;
        // Too low for even one list row: the list is left out, never painted over the tabs.
        if lay.list_bottom - top >= row_h {
            let list =
                Rect::from_min_max(pos2(inner.min.x, top), pos2(inner.max.x, lay.list_bottom));
            paint_list(ui, &p, list, id, view, cx, modal, now, &mut out);
        }
        if let Some(info_y) = lay.info_y {
            paint_info(&p, view, inner.min.x, info_y, inner.width());
        }
        paint_buttons(
            ui, &p, inner, btn_y, &lay_btn, id, view, cx, &buttons, active, modal, &mut out,
        );
    }

    if view.sessions.is_some() {
        paint_sessions(ui, &p, body, id, view, &mut out);
    }
    if view.confirm.is_some() {
        paint_confirm(ui, &p, body, id, view, &mut out);
    }
    if view.tab_choice.is_some() {
        paint_tab_choice(ui, &p, body, id, view, &mut out);
    }
    out
}

/// The labels of the switch of the list view and its width.
pub(super) struct ViewSwitch {
    grouped: Text,
    flat: Text,
    widths: [f32; 2],
    width: f32,
}

/// The switch fits right of a search field of at least this width (points before scaling).
pub(super) const SEARCH_MIN_W: f32 = 110.0;

/// The labels of the switch that fit in `avail`: the full ones, else the short ones, else none (the search field
/// keeps its room).
pub(super) fn view_switch_layout(p: &egui::Painter, avail: f32) -> Option<ViewSwitch> {
    let pad = sc(18.0);
    let make = |grouped: Text, flat: Text| {
        let widths = [
            text_width(p, &grouped.resolve(), 12.5) + pad,
            text_width(p, &flat.resolve(), 12.5) + pad,
        ];
        ViewSwitch {
            grouped,
            flat,
            widths,
            width: widths[0] + widths[1],
        }
    };
    [
        (t::conn::view_grouped(), t::conn::view_flat()),
        (t::conn::view_grouped_short(), t::conn::view_flat_short()),
    ]
    .into_iter()
    .map(|(g, f)| make(g, f))
    .find(|s| avail - s.width - sc(6.0) >= sc(SEARCH_MIN_W))
}

/// Paints the switch in `r`; returns the choice made by a click (`true`: flat list).
pub(super) fn paint_view_switch(
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    id: ConnHost,
    sw: &ViewSwitch,
    flat: bool,
    modal: bool,
) -> Option<bool> {
    let round = style::round(style::RADIUS_SM);
    p.rect_filled(r, round, BTN.c());
    let mut chosen = None;
    let mut x = r.min.x;
    for (k, (label, tip)) in [
        (&sw.grouped, t::conn::tip_view_grouped()),
        (&sw.flat, t::conn::tip_view_flat()),
    ]
    .into_iter()
    .enumerate()
    {
        let seg = Rect::from_min_size(pos2(x, r.min.y), vec2(sw.widths[k], r.height()));
        x += sw.widths[k];
        let on = (k == 1) == flat;
        let resp = ui.interact(
            seg,
            Id::unique(("conn-view-switch", id, k)),
            if modal { Sense::hover() } else { Sense::CLICK },
        );
        if on {
            p.rect_filled(seg, round, SELECTED.c());
        } else if resp.hovered() && !modal {
            p.rect_filled(seg, round, HOVER.c());
        }
        p.text_t(
            seg.center(),
            Align2::CENTER_CENTER,
            label.clone(),
            font(12.5),
            if on { TEXT.c() } else { DIM.c() },
        );
        if resp.clicked() && !on {
            chosen = Some(k == 1);
        }
        resp.on_hover_t(tip);
    }
    chosen
}
