//! The form of a connection ("Bearbeiten"/"Neu"): its rows, scrolling and the confirmation question.

use super::*;

pub(super) const FORM_ROW_H: f32 = 30.0;
/// Height of the heading of a group of the form.
pub(super) const FORM_GROUP_H: f32 = 26.0;
pub(super) const FORM_LABEL_W: f32 = 170.0;
pub(super) const FORM_MAX_W: f32 = 680.0;

/// Extra height under the tags field for the suggested tags.
pub(super) const FORM_SUGGEST_H: f32 = 22.0;

/// New scroll offset of the form rows: `row` (top, bottom) is brought into view, the result stays
/// within the scrollable range (nothing to scroll when everything fits).
pub(super) fn form_scroll(offset: f32, total: f32, view_h: f32, row: Option<(f32, f32)>) -> f32 {
    let mut o = offset;
    if let Some((top, bottom)) = row {
        if top < o {
            o = top;
        } else if bottom > o + view_h {
            o = bottom - view_h;
        }
    }
    o.clamp(0.0, (total - view_h).max(0.0))
}

/// Title, hint and (form of several connections) the column heading; returns the y below them.
fn paint_form_head(
    p: &egui::Painter,
    form: &crate::connview::EditForm,
    cx: &ListCtx,
    top: f32,
    left: f32,
    width: f32,
) -> f32 {
    let mut y = top;
    p.text_t(
        pos2(left, y + sc(10.0)),
        Align2::LEFT_CENTER,
        form.title.clone(),
        font(15.5),
        TEXT.c(),
    );
    y += sc(26.0);
    let hint = if let Some(m) = form.multi.as_deref() {
        multi_ui::form_hint(m, form.value(crate::connview::FieldId::AppliesTo))
    } else if let Some(h) = team_write::form_hint(form, cx.connections) {
        h
    } else if form.team.is_some() {
        t::linked::form_hint()
    } else if form.rdp.is_some() {
        t::conn::form_hint_rdp()
    } else if form.source.is_some() && form.name_locked() {
        t::conn::form_hint_overrides()
    } else {
        t::conn::form_hint()
    };
    let g = p.layout_t(hint, font(12.0), DIM.c(), width);
    let gh = g.size().y;
    p.galley(pos2(left, y), g, DIM.c());
    y += gh + sc(8.0);
    // Form of several connections: the heading of the column with the boxes.
    if form.multi.is_some() {
        p.text_t(
            pos2(left + sc(FORM_LABEL_W), y + sc(8.0)),
            Align2::LEFT_CENTER,
            t::connmulti::head_override(),
            font(11.5),
            DIM.c(),
        );
        y += sc(18.0);
    }
    y
}

/// Space above each row (heading of its group), the group headings and the heights of the rows.
struct RowLayout {
    above: Vec<f32>,
    headings: Vec<Option<Text>>,
    heights: Vec<f32>,
}

fn form_row_layout(
    form: &crate::connview::EditForm,
    preview_heading: bool,
    name_note_h: f32,
    n_suggestions: usize,
) -> RowLayout {
    let n_fields = form.fields.len();
    let mut preview_seen = false;
    let mut above = vec![0.0_f32; n_fields];
    let mut headings: Vec<Option<Text>> = vec![None; n_fields];
    let mut prev_group = None;
    for (i, f) in form.fields.iter().enumerate() {
        if preview_heading && f.id == crate::connview::FieldId::Preview && !preview_seen {
            preview_seen = true;
            above[i] = sc(FORM_GROUP_H) + sc(16.0);
            headings[i] = Some(t::teamwrite::label_preview());
            continue;
        }
        if !form.grouped || !form.is_shown(i) {
            continue;
        }
        let g = f.id.group();
        if prev_group != Some(g) {
            let first = prev_group.is_none();
            match g {
                FormGroup::Advanced => above[i] = sc(14.0),
                FormGroup::Connection | FormGroup::SignIn => {
                    above[i] = sc(FORM_GROUP_H) + if first { 0.0 } else { sc(12.0) };
                    headings[i] = Some(if g == FormGroup::Connection {
                        t::conn::group_connection()
                    } else {
                        t::conn::group_sign_in()
                    });
                }
            }
            prev_group = Some(g);
        }
    }
    let heights: Vec<f32> = form
        .fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if !form.is_shown(i) {
                return 0.0;
            }
            above[i]
                + sc(FORM_ROW_H)
                + if f.error.is_some() { 16.0 } else { 0.0 }
                + if f.id == crate::connview::FieldId::Name {
                    name_note_h
                } else {
                    0.0
                }
                + if f.id == crate::connview::FieldId::Tags && n_suggestions > 0 {
                    sc(FORM_SUGGEST_H)
                } else {
                    0.0
                }
        })
        .collect();
    RowLayout {
        above,
        headings,
        heights,
    }
}

/// The suggested tags as chips below the tags field (`field`: x and width); returns the one that
/// was clicked.
fn paint_tag_suggestions(
    wui: &mut egui::Ui,
    rp: &egui::Painter,
    id: ConnHost,
    suggestions: &[String],
    field: (f32, f32),
    cy: f32,
) -> Option<String> {
    let (field_x, field_w) = field;
    let mut x = field_x;
    let mut picked = None;
    // Room for the count of the tags left out ("+3"), if there are more than fit.
    let more_w = text_width(rp, "+99", 12.0) + sc(6.0);
    let mut shown_n = 0;
    for (k, g) in suggestions.iter().enumerate() {
        let text = Text::data(g.clone());
        let w = style::chip_width(rp, &text);
        let reserve = if k + 1 < suggestions.len() {
            more_w
        } else {
            0.0
        };
        if x + w + reserve > field_x + field_w {
            break;
        }
        shown_n += 1;
        let rect = style::paint_chip(rp, x, cy, &text, Tone::Source);
        let hit = wui.interact(rect, Id::unique(("conn-tag-suggest", id, k)), Sense::CLICK);
        if hit.clicked() {
            picked = Some(g.clone());
        }
        x = rect.max.x + sc(6.0);
    }
    if shown_n < suggestions.len() {
        rp.text_t(
            pos2(x, cy),
            Align2::LEFT_CENTER,
            Text::data(format!("+{}", suggestions.len() - shown_n)),
            font(12.0),
            DIM.c(),
        );
    }
    picked
}

/// The row that folds the rarely needed fields in and out at `at`; returns whether it was clicked.
/// `state`: width of the form, visible, folded out, has the keyboard position.
fn paint_advanced_row(
    wui: &mut egui::Ui,
    rp: &egui::Painter,
    id: ConnHost,
    label: Text,
    at: egui::Pos2,
    state: (f32, bool, bool, bool),
) -> bool {
    let (width, visible, advanced_open, focused) = state;
    let mut clicked = false;
    let row = Rect::from_min_size(
        at,
        vec2(
            width.min(sc(FORM_LABEL_W) + sc(160.0)),
            sc(FORM_ROW_H) - sc(4.0),
        ),
    );
    let hit = wui.interact(row, Id::unique(("conn-advanced", id)), Sense::CLICK);
    if visible {
        if hit.hovered() {
            rp.rect_filled(row, style::round(style::RADIUS_SM), HOVER.c());
        }
        if focused {
            rp.rect_stroke(
                row,
                style::round(style::RADIUS_SM),
                Stroke::new(1.5, ACCENT),
                StrokeKind::Inside,
            );
        }
        let mark = if advanced_open {
            "\u{25BE}"
        } else {
            "\u{25B8}"
        };
        rp.text_t(
            pos2(row.min.x + sc(8.0), row.center().y),
            Align2::LEFT_CENTER,
            Text::data(mark.to_owned()),
            font(13.0),
            DIM.c(),
        );
        rp.text_t(
            pos2(row.min.x + sc(26.0), row.center().y),
            Align2::LEFT_CENTER,
            label,
            font(13.5),
            TEXT.c(),
        );
    }
    if hit.clicked() {
        clicked = true;
    }
    clicked
}

/// The buttons of the form at `at` (left, top); returns what was pressed and whether the one that
/// resets to the file's values was.
fn paint_form_buttons(
    ui: &egui::Ui,
    p: &egui::Painter,
    id: ConnHost,
    form: &crate::connview::EditForm,
    at: (f32, f32),
    cursor: usize,
    active: bool,
) -> (Option<FormOutcome>, bool) {
    let save_pos = form.save_position();
    let mut outcome = None;
    let (left, btn_y) = at;
    let mut x = left;
    // Copying into a connection file says what the main button does.
    let main = if form
        .file
        .as_deref()
        .is_some_and(|f| matches!(f.what, crate::connview::team_file::FileWhat::Copy { .. }))
    {
        t::teamwrite::btn_copy_go()
    } else {
        t::conn::btn_save()
    };
    let mut labels = vec![main, t::conn::btn_cancel()];
    if form.reset_position().is_some() {
        // The form of the overrides of a connection of a linked file: back to the file's values.
        labels.push(t::linked::btn_reset_team());
    }
    let mut reset = false;
    for (j, label) in labels.into_iter().enumerate() {
        let w = text_width(p, &label.resolve(), 13.0) + sc(30.0);
        let r = Rect::from_min_size(pos2(x, btn_y), vec2(w, sc(BTN_H)));
        x += w + sc(8.0);
        let keyboard = active && cursor == save_pos + j;
        if crate::view::ui::button(
            ui,
            p,
            r,
            Id::unique(("conn-form-btn", id, j)),
            &label,
            ButtonLook::PLAIN.focus(keyboard).primary(j == 0),
        ) {
            match j {
                0 => outcome = Some(FormOutcome::Save),
                1 => outcome = Some(FormOutcome::Cancel),
                _ => reset = true,
            }
        }
    }
    (outcome, reset)
}

/// Opens the file dialog for the key file (or the new connection file when copying); the result
/// arrives in `form.key_pick`.
fn start_key_pick(ctx: &egui::Context, form: &mut crate::connview::EditForm) {
    let ctx = ctx.clone();
    let ask = if form
        .file
        .as_deref()
        .is_some_and(|f| matches!(f.what, crate::connview::team_file::FileWhat::Copy { .. }))
    {
        crate::filedlg::Ask::SaveAs {
            title: t::teamwrite::pick_new_title(),
            name: "connections.toml".to_owned(),
        }
    } else {
        crate::filedlg::Ask::OpenFiles {
            title: t::conn::pick_key_title(),
        }
    };
    let rx = crate::filedlg::show(ask, move || ctx.request_repaint());
    form.key_pick = Some(crate::connview::KeyPick(std::sync::Arc::new(
        std::sync::Mutex::new(rx),
    )));
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_form(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    id: ConnHost,
    view: &mut ConnView,
    cx: &ListCtx,
    active: bool,
    out: &mut Painted,
) {
    // "Gilt für" may have been switched to the other way: the form is another one then.
    view.sync_applies(cx);
    // A question over the form: the keyboard is the question's.
    let asking = view.confirm.is_some();
    let Some(form) = view.form.as_mut() else {
        return;
    };
    form.sync_multi();
    form.sync_file(cx.connections);
    form.ensure_baseline();
    let width = inner.width().min(sc(FORM_MAX_W));
    let left = inner.min.x;
    let y = paint_form_head(p, form, cx, inner.min.y, left, width);

    // Buttons at the bottom, the error line above them.
    let btn_y = inner.max.y - sc(BTN_H);
    // The line above the buttons wraps (a message about a colleague's change is long), at most a few lines.
    let busy = form.file.as_ref().is_some_and(|f| f.busy);
    let err_galley = form.error.clone().map(|e| {
        let color = if busy { DIM.c() } else { ERROR.c() };
        p.layout_t(e, font(12.5), color, inner.width())
    });
    let err_h = err_galley
        .as_ref()
        .map_or(0.0, |g| (g.size().y + sc(8.0)).clamp(22.0, sc(80.0)));
    let rows_bottom = btn_y - err_h - sc(6.0);
    let view_h = (rows_bottom - y).max(sc(FORM_ROW_H));

    // The tags to suggest below the tags field (a click on one takes it over).
    let suggestions = form.tag_suggestions();
    // What a new name does, under the field "Name" once the name is changed.
    let name_note = team_write::rename_note(form).map(|n| {
        p.layout_t(
            n,
            font(11.5),
            DIM.c(),
            (width - sc(FORM_LABEL_W) - sc(12.0)).max(sc(120.0)),
        )
    });
    let name_note_h = name_note.as_ref().map_or(0.0, |g| g.size().y + sc(4.0));
    // The copy form says what the rows below the options are.
    let preview_heading = form
        .file
        .as_deref()
        .is_some_and(|f| matches!(f.what, crate::connview::team_file::FileWhat::Copy { .. }));
    // Row heights (a field with an error is taller); scroll so the focused row is visible.
    form.poll_key_pick();
    // Space above a row: the heading of its group, or a gap before "Erweitert"; hidden rows have no height.
    let n_fields = form.fields.len();
    let RowLayout {
        above,
        headings,
        heights,
    } = form_row_layout(form, preview_heading, name_note_h, suggestions.len());
    let total: f32 = heights.iter().sum();
    let rows_clip = Rect::from_min_max(pos2(left, y), pos2(inner.max.x, rows_bottom));
    let max_off = (total - view_h).max(0.0);
    // The focused row comes into view when the keyboard position moved.
    let row = (form.scrolled_to != Some(form.cursor)).then(|| {
        if form.cursor >= form.fields.len() {
            (total, total)
        } else {
            let top: f32 = heights[..form.cursor].iter().sum();
            (top, top + heights[form.cursor])
        }
    });
    form.scrolled_to = Some(form.cursor);
    // Form of several connections: a box "für alle überschreiben" before every field that can be written.
    let overrides: Vec<Option<bool>> = (0..n_fields).map(|i| form.override_of(i)).collect();
    let ov_w = if form.multi.is_some() {
        sc(multi_ui::OVERRIDE_W)
    } else {
        0.0
    };
    let mut touched: Vec<usize> = Vec::new();
    let mut toggled: Vec<usize> = Vec::new();
    let field_w =
        (width - sc(FORM_LABEL_W) - ov_w - if max_off > 0.0 { 10.0 } else { 0.0 }).max(80.0);
    let locked = form.name_locked();
    let cursor = form.cursor;
    let mut focus_field = None;
    // The fields are egui's text fields and drop-downs in an egui `ScrollArea`
    // (wheel, scroll bar and clipping are egui's); every row is laid out (also rows
    // scrolled out of view, clipped), so the ids of the widgets stay the same.
    let mut wui = inputs::child_ui(ui, Id::unique(("conn-form", id)), rows_clip, rows_clip);
    let mut ids = Vec::with_capacity(form.fields.len());
    let mut cursor_id = None;
    let mut name_id = None;
    let host_now = form.value(crate::connview::FieldId::Host).to_owned();
    let advanced_open = form.advanced_open;
    let mut advanced_click = None;
    let mut browse_clicked = false;
    // A field under the pointer gets a light border; the accent frame belongs to the focused one alone.
    wui.style_mut().visuals.widgets.hovered.bg_stroke = Stroke::new(
        1.0,
        style::mix(
            Tok(AppColor::InputBorder).c(),
            Tok(AppColor::LabelText).c(),
            0.55,
        ),
    );
    let mut area = egui::ScrollArea::vertical()
        .id_salt(("conn-form-scroll", id))
        .auto_shrink([false, false])
        // A drop-down list that is open keeps its place: the wheel does not scroll the rows then.
        .scroll_source(if inputs::popup_rects(ui.ctx()).is_empty() {
            egui::scroll_area::ScrollSource::SCROLL_BAR
                | egui::scroll_area::ScrollSource::MOUSE_WHEEL
        } else {
            egui::scroll_area::ScrollSource::SCROLL_BAR
        });
    if let Some(row) = row {
        let to = form_scroll(form.scroll_y, total, view_h, Some(row));
        if (to - form.scroll_y).abs() > 0.5 {
            area = area.vertical_scroll_offset(to);
        }
    }
    let shown = area.show(&mut wui, |wui| {
        let (origin, _) = wui.allocate_exact_size(vec2(width, total), egui::Sense::hover());
        let rp = wui.painter().clone();
        let left = origin.min.x;
        let field_x = left + sc(FORM_LABEL_W) + ov_w;
        let mut cell_y = origin.min.y;
        for (i, f) in form.fields.iter_mut().enumerate() {
            let h = heights[i];
            if h == 0.0 {
                continue;
            }
            let fy = cell_y + above[i];
            if let Some(title) = &headings[i] {
                // The heading of a group, with a thin rule under it.
                let cy = cell_y + above[i] - sc(FORM_GROUP_H) / 2.0 + sc(2.0);
                rp.text_t(
                    pos2(left, cy),
                    Align2::LEFT_CENTER,
                    title.clone(),
                    font(13.5),
                    TEXT.c(),
                );
                let ry = cy + sc(11.0);
                rp.hline(left..=left + width, ry, Stroke::new(1.0, LINE.c()));
            }
            let r = Rect::from_min_size(pos2(field_x, fy), vec2(field_w, sc(FORM_ROW_H) - sc(4.0)));
            let visible = r.max.y > rp.clip_rect().min.y && r.min.y < rp.clip_rect().max.y;
            if f.id == crate::connview::FieldId::Advanced {
                // The row that folds the rarely needed fields in and out.
                let at = pos2(left, fy);
                let shown = (width, visible, advanced_open, cursor == i && active);
                if paint_advanced_row(wui, &rp, id, f.label.clone(), at, shown) {
                    advanced_click = Some(i);
                }
                cell_y += h;
                continue;
            }
            if visible {
                rp.text_t(
                    pos2(left, fy + (sc(FORM_ROW_H) - sc(4.0)) / 2.0),
                    Align2::LEFT_CENTER,
                    f.label.clone(),
                    font(13.0),
                    DIM.c(),
                );
            }
            if let Some(on) = overrides[i] {
                let b = Rect::from_min_size(
                    pos2(field_x - ov_w, fy),
                    vec2(ov_w, sc(FORM_ROW_H) - sc(4.0)),
                );
                let hit = wui.interact(b, Id::unique(("conn-override", id, i)), Sense::CLICK);
                if visible {
                    multi_ui::paint_override(&rp, b, on, hit.hovered());
                }
                if hit.clicked() {
                    toggled.push(i);
                }
                hit.on_hover_t(t::connmulti::tip_override());
            }
            let readonly = (f.id == crate::connview::FieldId::Name && locked)
                || f.id == crate::connview::FieldId::Preview;
            let resp = if f.switch.is_some() {
                // A two-valued option: the switch of the settings. It shows the effective
                // value; only a click writes one. The keyboard (Space) is the form's: a key press
                // that egui turns into a click is ignored here.
                let mut on = f.switch_on();
                let text = f.placeholder.clone();
                let resp = wui
                    .scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(r)
                            .id_salt(("conn-row", i))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            ui.checkbox_t(&mut on, text)
                        },
                    )
                    .inner;
                if resp.changed() && resp.ctx.input(|i| i.pointer.any_released()) {
                    f.set_switch(on);
                    touched.push(i);
                }
                resp
            } else if let Some(choices) = &f.choices {
                let labels: Vec<Text> = choices.iter().map(|c| f.choice_text(c)).collect();
                // A value that is none of the choices stays shown as it is (never silently entry 0).
                let at = choices.iter().position(|c| c.value == f.value);
                let (resp, chosen) = wui
                    .scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(r)
                            .id_salt(("conn-row", i))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            let mut d = inputs::Dropdown::new(("conn-choice", i), &labels)
                                .width(r.width())
                                .current(at);
                            if at.is_none() {
                                d = d.text(Text::data(f.value.clone()));
                            }
                            d.show(ui)
                        },
                    )
                    .inner;
                if let Some(c) = chosen.and_then(|s| choices.get(s)) {
                    f.value.clone_from(&c.value);
                    f.error = None;
                    touched.push(i);
                }
                resp
            } else if readonly {
                // Read-only, but the text can still be selected and copied.
                let mut shown = f.value.as_str();
                wui.put(
                    r,
                    inputs::Field::new(
                        Id::unique(("conn-field", id, i)),
                        egui::TextEdit::singleline(&mut shown).min_size(r.size()),
                    ),
                )
            } else {
                let masked = f.id == crate::connview::FieldId::Password;
                // The key file has a button for the file dialog beside its field.
                // The path of a new connection file has one for the "save as" dialog.
                let browse_label = match f.id {
                    crate::connview::FieldId::Identity => Some(t::conn::btn_choose_key()),
                    crate::connview::FieldId::CopyPath => Some(t::teamwrite::btn_browse()),
                    _ => None,
                };
                let browse = browse_label.is_some();
                let btn_w = browse_label
                    .as_ref()
                    .map_or(0.0, |l| text_width(&rp, &l.resolve(), 13.0) + sc(24.0));
                let tr = Rect::from_min_size(
                    r.min,
                    vec2(
                        (r.width() - if browse { btn_w + sc(6.0) } else { 0.0 }).max(60.0),
                        r.height(),
                    ),
                );
                // The name is the host while it is empty.
                let ph = if f.id == crate::connview::FieldId::Name && !host_now.is_empty() {
                    Text::data(host_now.clone())
                } else {
                    f.placeholder.clone()
                };
                let field = inputs::Field::new(
                    Id::unique(("conn-field", id, i)),
                    tangram_i18n_egui::hint_text(
                        egui::TextEdit::singleline(&mut f.value).min_size(tr.size()),
                        ph,
                    ),
                );
                // The password to remember is masked (dots, no copy, no undo history).
                let resp = wui.put(tr, if masked { field.password() } else { field });
                if browse && visible {
                    let b = Rect::from_min_size(
                        pos2(tr.max.x + sc(6.0), r.min.y),
                        vec2(btn_w, r.height()),
                    );
                    if crate::view::ui::button(
                        wui,
                        &rp,
                        b,
                        Id::unique(("conn-key-browse", id)),
                        browse_label.as_ref().unwrap_or(&t::conn::btn_choose_key()),
                        ButtonLook::PLAIN,
                    ) {
                        browse_clicked = true;
                    }
                }
                if resp.changed() {
                    if f.id == crate::connview::FieldId::Port {
                        f.value.retain(|c| c.is_ascii_digit());
                    }
                    f.error = None;
                    touched.push(i);
                }
                resp
            };
            // The read-only name belongs to the form too (it is never wanted, but a click on it must
            // not keep egui's focus away from the form's own Tab order).
            ids.push(resp.id);
            if readonly {
                name_id = Some(resp.id);
            }
            if !readonly {
                if cursor == i {
                    cursor_id = Some(resp.id);
                }
                if inputs::taken_by_pointer(&resp) && cursor != i {
                    focus_field = Some(i);
                }
            }
            if visible {
                if f.error.is_some() {
                    rp.rect_stroke(
                        r,
                        style::round(style::RADIUS_SM),
                        Stroke::new(1.5, ERROR),
                        StrokeKind::Inside,
                    );
                }
                // A preview row is no field one could expect to change: no note.
                if readonly && f.id != crate::connview::FieldId::Preview {
                    rp.text_t(
                        r.right_center() - vec2(sc(8.0), 0.0),
                        Align2::RIGHT_CENTER,
                        t::conn::not_editable(),
                        font(11.5),
                        MUTED.c(),
                    );
                }
                if f.id == crate::connview::FieldId::Tags
                    && !suggestions.is_empty()
                    && let Some(g) = paint_tag_suggestions(
                        wui,
                        &rp,
                        id,
                        &suggestions,
                        (field_x, field_w),
                        fy + sc(FORM_ROW_H) + sc(FORM_SUGGEST_H) / 2.0 - sc(4.0),
                    )
                {
                    f.value = tangram_config::complete_tag(&f.value, &g);
                    f.error = None;
                    touched.push(i);
                }
                if let Some(e) = &f.error {
                    rp.text_t(
                        pos2(field_x, fy + sc(FORM_ROW_H) - sc(2.0)),
                        Align2::LEFT_TOP,
                        e.clone(),
                        font(12.0),
                        ERROR.c(),
                    );
                }
                if f.id == crate::connview::FieldId::Name
                    && let Some(g) = &name_note
                {
                    let dy = if f.error.is_some() { 16.0 } else { 0.0 };
                    rp.galley(
                        pos2(field_x, fy + sc(FORM_ROW_H) - sc(2.0) + dy),
                        g.clone(),
                        DIM.c(),
                    );
                }
            }
            cell_y += h;
        }
    });
    form.scroll_y = shown.state.clamped_offset().y;
    // A value typed or chosen in the form of several connections switches its field on.
    for i in touched {
        form.touch(i);
    }
    for i in toggled {
        form.toggle_override(i);
    }
    // A click into the read-only name keeps the keyboard there (to select and copy) until the
    // form's keyboard position moves (Tab).
    let last_cursor_id = Id::unique(("conn-form-cursor", id));
    let moved = ui.ctx().data(|d| d.get_temp::<usize>(last_cursor_id)) != Some(cursor);
    ui.ctx().data_mut(|d| d.insert_temp(last_cursor_id, cursor));
    let on_name = locked && name_id.is_some_and(|n: Id| ui.ctx().memory(|m| m.has_focus(n)));
    let want = match cursor_id {
        _ if asking => inputs::Want::Nothing,
        _ if active && on_name && !moved => inputs::Want::Keep,
        Some(w) if active && focus_field.is_none() => inputs::Want::Field(w),
        _ if focus_field.is_some() => inputs::Want::Keep,
        _ => inputs::Want::Nothing,
    };
    inputs::sync_focus(ui.ctx(), Id::unique(("conn-form", id)), &ids, want);
    if let Some(g) = err_galley {
        // While a connection file is written the line says so (not an error).
        let color = if busy { DIM.c() } else { ERROR.c() };
        p.with_clip_rect(Rect::from_min_size(
            pos2(left, rows_bottom + sc(2.0)),
            vec2(inner.width(), err_h),
        ))
        .galley(pos2(left, rows_bottom + sc(4.0)), g, color);
    }
    let save_pos = form.save_position();
    let (outcome, reset) = paint_form_buttons(ui, p, id, form, (left, btn_y), cursor, active);
    if reset {
        form.cursor = save_pos + 2;
        form.reset_to_team();
    }
    if let Some(i) = focus_field {
        form.cursor = i;
    }
    if let Some(i) = advanced_click {
        form.cursor = i;
        form.set_advanced(!form.advanced_open);
    }
    if browse_clicked && form.key_pick.is_none() {
        start_key_pick(ui.ctx(), form);
    }
    if let Some(o) = outcome
        && let Some(c) = view.form_outcome(o, cx)
    {
        out.cmds.push(c);
    }
}

pub(super) fn paint_confirm(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    id: ConnHost,
    view: &mut ConnView,
    out: &mut Painted,
) {
    let Some(c) = view.confirm.as_ref() else {
        return;
    };
    // Dim the rest and block the mouse below.
    p.rect_filled(body, 0.0, Tok(AppColor::DimOverlay));
    let _ = ui.interact(body, Id::unique(("conn-modal", id)), Sense::CLICK);
    let width = (body.width() - 24.0).clamp(200.0, 540.0);
    let text = p.layout_t(c.text.clone(), font(13.5), TEXT.c(), width - sc(28.0));
    // The keys of the question, from the table its key handling uses.
    let hint = crate::dialog_keys::layout(p, &c.key_hints(), MUTED.c(), width - sc(28.0));
    let hint_h = hint.as_ref().map_or(0.0, |h| h.size().y + sc(8.0));
    let height = text.size().y + sc(28.0) + sc(BTN_H) + sc(20.0) + hint_h;
    let rect = Rect::from_center_size(body.center(), vec2(width, height));
    p.rect_filled(rect, style::round(style::RADIUS), PANEL);
    p.rect_stroke(
        rect,
        style::round(style::RADIUS),
        Stroke::new(1.0, ACCENT),
        StrokeKind::Inside,
    );
    let ty = rect.min.y + sc(14.0);
    let th = text.size().y;
    p.galley(pos2(rect.min.x + sc(14.0), ty), text, TEXT.c());
    let mut x = rect.min.x + sc(14.0);
    let y = ty + th + sc(14.0);
    let labels = [c.ok_label.clone(), t::conn::btn_cancel()];
    let cursor = c.cursor;
    let mut answer = None;
    for (j, label) in labels.into_iter().enumerate() {
        let w = text_width(p, &label.resolve(), 13.0) + sc(30.0);
        let r = Rect::from_min_size(pos2(x, y), vec2(w, sc(BTN_H)));
        x += w + sc(8.0);
        if crate::view::ui::button(
            ui,
            p,
            r,
            Id::unique(("conn-confirm-btn", id, j)),
            &label,
            ButtonLook::PLAIN.danger(j == 0).focus(cursor == j),
        ) {
            answer = Some(j == 0);
        }
    }
    if let Some(h) = hint {
        p.galley(
            pos2(rect.min.x + sc(14.0), y + sc(BTN_H) + sc(8.0)),
            h,
            MUTED.c(),
        );
    }
    if let Some(yes) = answer
        && let Some(cmd) = view.confirm_answer(yes)
    {
        out.cmds.push(cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_scroll_stays_in_range_and_follows_the_focus() {
        // Everything fits: never scrolled.
        assert_eq!(form_scroll(50.0, 100.0, 200.0, None), 0.0);
        assert_eq!(form_scroll(0.0, 100.0, 200.0, Some((60.0, 90.0))), 0.0);
        // Wheel beyond the ends is clamped.
        assert_eq!(form_scroll(-20.0, 400.0, 100.0, None), 0.0);
        assert_eq!(form_scroll(900.0, 400.0, 100.0, None), 300.0);
        // A row below the view scrolls it in at the bottom, one above at the top.
        assert_eq!(form_scroll(0.0, 400.0, 100.0, Some((150.0, 180.0))), 80.0);
        assert_eq!(
            form_scroll(200.0, 400.0, 100.0, Some((120.0, 150.0))),
            120.0
        );
        // A row already in view leaves the offset alone.
        assert_eq!(
            form_scroll(100.0, 400.0, 100.0, Some((120.0, 150.0))),
            100.0
        );
        // The buttons (after the last field) scroll to the end.
        assert_eq!(form_scroll(0.0, 400.0, 100.0, Some((400.0, 400.0))), 300.0);
    }
}
