//! The connections block: drawing, mouse and keyboard routing, and what its commands do
//! in the app (open blocks, reconnect, disconnect, write `connections.toml`). The state and the
//! keyboard logic are in `connview.rs`.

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

use crate::app::{ACCENT, DIM_TEXT, GAP, HEADER_TEXT, NoticeSource, TangramApp, to_layout};
use crate::connview::{
    Btn, BtnAct, Confirm, ConnCmd, ConnView, Focus, FormOutcome, Link, ListCtx, MRow, ManageItem,
    OpenItem, OpenRow, Section, SshInfo, Target, ValidateCtx, chip_text, filter_manage,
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
use crate::view::zscale::sc;

pub(crate) const BG: Tok = Tok(AppColor::PanelBg);
const PANEL: Tok = Tok(AppColor::MenuBg);
const SELECTED_BG: Tok = Tok(AppColor::SelectionBg);
const HOVER_BG: Tok = Tok(AppColor::MenuHover);
const BTN_BG: Tok = Tok(AppColor::ButtonBg);
const BTN_HOVER: Tok = Tok(AppColor::ButtonHover);
const DANGER_BG: Tok = Tok(AppColor::DangerBg);
const ERROR_TEXT: Tok = Tok(AppColor::ErrorText);
const OK_TEXT: Tok = Tok(AppColor::OkText);
/// Hints, placeholders, disabled labels.
const MUTED: Tok = Tok(AppColor::TextMuted);
const LINE: Tok = Tok(AppColor::Border);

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
const FORM_ROW_H: f32 = 30.0;
const FORM_LABEL_W: f32 = 170.0;
const FORM_MAX_W: f32 = 680.0;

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

/// A button; returns `true` if it was clicked.
#[allow(clippy::too_many_arguments)]
fn button(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: Id,
    label: &Text,
    enabled: bool,
    danger: bool,
    keyboard: bool,
    sense_click: bool,
) -> bool {
    let label = label.resolve();
    let resp = ui.interact(
        rect,
        id,
        if sense_click && enabled {
            Sense::CLICK
        } else {
            Sense::hover()
        },
    );
    let fill = if danger && enabled {
        DANGER_BG
    } else if resp.hovered() && enabled && sense_click {
        BTN_HOVER
    } else {
        BTN_BG
    };
    p.rect_filled(rect, style::round(style::RADIUS_SM), fill);
    if keyboard {
        p.rect_stroke(
            rect,
            style::round(style::RADIUS_SM),
            Stroke::new(1.5, ACCENT),
            StrokeKind::Outside,
        );
    }
    // A button wider than the block: the label is shortened (never cut off on both sides).
    let shown =
        crate::view::status::ellipsize(&label, rect.width() - 8.0, &|t| text_width(p, t, 13.0));
    p.text_t(
        rect.center(),
        Align2::CENTER_CENTER,
        Text::data(shown.clone()),
        font(13.0),
        if enabled { HEADER_TEXT.c() } else { MUTED.c() },
    );
    if shown != label {
        return resp.on_hover_t(Text::data(label)).clicked() && enabled && sense_click;
    }
    resp.clicked() && enabled && sense_click
}

/// Gap between two buttons of a row and between two rows of buttons.
const BTN_GAP: f32 = 8.0;
const BTN_ROW_GAP: f32 = 6.0;

/// Wraps buttons of the given widths into rows of at most `max_w`: the x offset and row of each
/// button, and the number of rows (at least 1). A button wider than the row has a row of its own.
fn wrap_slots(widths: &[f32], max_w: f32, gap: f32) -> (Vec<(f32, usize)>, usize) {
    let mut out = Vec::with_capacity(widths.len());
    let (mut x, mut row) = (0.0_f32, 0_usize);
    for &w in widths {
        if x > 0.0 && x + w > max_w {
            x = 0.0;
            row += 1;
        }
        out.push((x, row));
        x += w + gap;
    }
    (out, row + 1)
}

/// `text` cut to at most `max_w` points with "…" at the end (unchanged if it fits).
fn fit_text(p: &egui::Painter, text: &str, size: f32, max_w: f32) -> String {
    if text_width(p, text, size) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        if text_width(p, &cand, size) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

/// "2 Blöcke"; blocks of a connection that is not up are marked, so that the number is not
/// read as "connected".
/// Tooltip of an "Open" row: title and full status, and how many blocks are not counted.
fn row_tooltip(row: &OpenRow) -> Text {
    let mut tip = t::conn::tip_row(row.status.clone(), Text::data(row.title.clone()));
    if row.views > 0 {
        tip = t::conn::concat(tip, t::conn::tip_views(row.blocks, row.views));
    }
    if row.ended > 0 {
        tip = t::conn::concat(tip, t::conn::tip_ended(row.ended));
    }
    tip
}

/// Keys the connections view handles itself rather than as typed text or shortcuts. `modal`: the edit form or
/// the delete question is open; then Space belongs to it (switches a choice field, answers the question, types a
/// space in a text field). In the list Space stays text (the search of "Verwalten").
pub(crate) fn conn_handles_key(key: egui::Key, mods: egui::Modifiers, modal: bool) -> bool {
    use egui::Key as K;
    // The keys bound to the block navigation (factory: Ctrl+Shift+Arrow) are never the view's, so
    // the keyboard cannot get stuck in the block.
    let block_nav = crate::keys::is_nav_key(key, None, mods);
    !mods.alt
        && !block_nav
        && (matches!(
            key,
            K::Escape
                | K::Tab
                | K::Enter
                | K::Backspace
                | K::Delete
                | K::ArrowLeft
                | K::ArrowRight
                | K::ArrowUp
                | K::ArrowDown
                | K::Home
                | K::End
                | K::PageUp
                | K::PageDown
        ) || (modal && key == K::Space))
}

/// Keys of the tab "Geheimnisse" that the view takes: the arrows switch the tabs while no field has the
/// keyboard. Tab, Enter, Space and the rest belong to egui's widgets there; Ctrl+Shift+Arrow
/// stays block navigation.
pub(crate) fn secrets_tab_key(key: egui::Key, mods: egui::Modifiers) -> bool {
    !mods.any() && matches!(key, egui::Key::ArrowLeft | egui::Key::ArrowRight)
}

/// Adds `n` blocks waiting for Enter (a restored command) to the row of their connection: counted like a
/// terminal, and like every block of a connection that is down among the disconnected ones.
fn count_waiting(row: &mut OpenRow, n: usize) {
    if row.link == Link::Down {
        row.ended += n;
    } else {
        row.blocks += n;
    }
}

fn blocks_text(row: &OpenRow) -> Text {
    // Only background work keeps the connection: say which.
    if row.in_background() {
        return if row.background.transfers > 0 {
            t::conn::blocks_background_transfers(row.background.transfers)
        } else {
            t::conn::blocks_background_install()
        };
    }
    // Views count too, unless the connection is down (then only the ended terminals are named).
    let views = if row.link == Link::Down { 0 } else { row.views };
    let base = match row.blocks + views {
        // Only ended (but visible) blocks left: say so instead of "no block".
        0 if row.ended > 0 => return t::conn::blocks_ended(row.ended),
        0 => return t::conn::blocks_none(),
        n => t::conn::blocks(n),
    };
    match row.link {
        Link::Up | Link::Down => base,
        Link::Busy => t::conn::blocks_connecting(base),
    }
}

/// Id of the search field of "Verwalten" in connections view `view`.
fn search_id(view: BlockId) -> Id {
    Id::unique(("conn-search-field", view))
}

/// Whether a text field or drop-down of connections view `view` has egui's keyboard focus.
fn owns_focus(ctx: &egui::Context, view: BlockId) -> bool {
    inputs::form_has_focus(ctx, Id::unique(("conn-form", view)))
        || inputs::form_has_focus(ctx, Id::unique(("conn-search", view)))
}

/// Keys for a connections view whose text field or drop-down has the keyboard: egui
/// edits the text and works the drop-down itself; the view only gets the keys that move
/// between fields or end the form (and, from the search field, move in the list). Returns
/// whether the key goes to the view. `form`: the edit form is open; `popup`: an egui list or
/// menu is open (Enter and Esc are for it).
fn field_key_to_view(key: egui::Key, mods: egui::Modifiers, form: bool, popup: bool) -> bool {
    use egui::Key as K;
    if mods.ctrl || mods.alt || popup {
        return false;
    }
    match key {
        K::Tab | K::Enter | K::Escape => true,
        K::ArrowUp | K::ArrowDown | K::PageUp | K::PageDown => !form,
        _ => false,
    }
}

fn text_width(p: &egui::Painter, text: &str, size: f32) -> f32 {
    p.layout_no_wrap_data(text, font(size), Color32::WHITE)
        .size()
        .x
}

/// Draws the connections view into `body` and handles the mouse. The one drawing for the three
/// places: the block (`framed`: it fills its body), the status bar popup and the settings
/// section (the caller draws the background).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint(
    ui: &egui::Ui,
    body: Rect,
    id: BlockId,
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
    if view.form.is_some() {
        paint_form(ui, &p, inner, id, view, cx, active, &mut out);
        return out;
    }
    let modal = view.is_modal();
    view.clamp(cx);

    // Section tabs.
    let mut x = inner.min.x;
    let mut full = vec![
        t::conn::tab_open(cx.open.len()).resolve(),
        t::conn::tab_manage(cx.manage.len()).resolve(),
    ];
    let mut short = vec![
        t::conn::tab_open_short().resolve(),
        t::conn::tab_manage_short().resolve(),
    ];
    let mut kinds = vec![Section::Open, Section::Manage];
    if !view.no_secrets_tab {
        full.push(t::conn::tab_secrets().resolve());
        short.push(t::conn::tab_secrets().resolve());
        kinds.push(Section::Secrets);
    }
    let measure =
        |set: &[String]| -> Vec<f32> { set.iter().map(|t| text_width(&p, t, 14.0)).collect() };
    let (use_short, tab_pad, tabs_fit) =
        tab_variant(&measure(&full), &measure(&short), inner.width());
    let labels = if use_short { short } else { full };
    let sections: Vec<(Section, &String)> = kinds.iter().copied().zip(labels.iter()).collect();
    let mut tab_w: Vec<f32> = labels
        .iter()
        .map(|l| text_width(&p, l, 14.0) + tab_pad)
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
            text_width(&p, t, 14.0)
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
            p.rect_filled(r, style::round(style::RADIUS_SM), SELECTED_BG);
        } else if resp.hovered() && !modal {
            p.rect_filled(r, style::round(style::RADIUS_SM), HOVER_BG);
        }
        p.with_clip_rect(r).text_t(
            r.center(),
            Align2::CENTER_CENTER,
            Text::data(shown),
            font(14.0),
            if current {
                HEADER_TEXT.c()
            } else {
                DIM_TEXT.c()
            },
        );
        if resp.clicked()
            && let Some(c) = view.set_section(section)
        {
            out.cmds.push(c);
        }
    }
    // Key hint: only where it fits right of the tabs, never over them.
    for hint in [
        t::conn::hint_keys_long(Key::Enter.label(), Key::Tab.label()),
        t::conn::hint_keys_short(Key::Enter.label()),
    ] {
        let w = text_width(&p, &hint.resolve(), 11.5);
        if inner.max.x - w >= x + sc(12.0) {
            p.text_t(
                pos2(inner.max.x, inner.min.y + sc(TAB_H) / 2.0),
                Align2::RIGHT_CENTER,
                hint,
                font(11.5),
                MUTED.c(),
            );
            break;
        }
    }

    // Search field ("Verwalten").
    let mut top = inner.min.y + sc(TAB_H) + sc(6.0);
    if view.section == Section::Manage {
        let r = Rect::from_min_size(pos2(inner.min.x, top), vec2(inner.width(), sc(SEARCH_H)));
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
    let (slots, btn_rows) = wrap_slots(&widths, inner.width(), sc(BTN_GAP));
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
            ui, &p, inner, btn_y, &slots, &widths, id, view, cx, &buttons, active, modal, &mut out,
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

/// Height below the tabs under which the content scrolls: one list row plus the button rows.
fn scroll_threshold(btn_block: f32, row_h: f32) -> f32 {
    row_h + sc(2.0) + btn_block
}

/// Most list rows shown while the content scrolls.
const SCROLLED_LIST_ROWS: usize = 4;

/// The info line (message below the list).
fn paint_info(p: &egui::Painter, view: &ConnView, x: f32, y: f32, w: f32) {
    if let Some((text, error)) = &view.info {
        p.with_clip_rect(Rect::from_min_size(pos2(x, y), vec2(w, sc(INFO_H))))
            .text_t(
                pos2(x, y + sc(INFO_H) / 2.0),
                Align2::LEFT_CENTER,
                text.clone(),
                font(12.5),
                if *error { ERROR_TEXT.c() } else { OK_TEXT.c() },
            );
    }
}

/// The list, the info line and the buttons in a vertical scroll area over `area`: used when the
/// block is too low for the fixed layout.
#[allow(clippy::too_many_arguments)]
fn paint_scrolled(
    ui: &egui::Ui,
    area: Rect,
    id: BlockId,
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
    let (slots, btn_rows) = wrap_slots(&widths, w, sc(BTN_GAP));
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
                        vec2(widths[i], sc(BTN_H)),
                    );
                    wui.scroll_to_rect(r, None);
                }
                wui.ctx().data_mut(|d| d.insert_temp(key, i));
            }
            paint_buttons(
                wui, &rp, btn_area, y, &slots, &widths, id, view, cx, buttons, active, modal, out,
            );
        });
}

/// Vertical layout of the part below the tabs/search field.
#[derive(Debug, PartialEq)]
struct BottomLayout {
    /// Top of the button rows.
    btn_y: f32,
    /// Top of the info line; `None` when there is no room for it.
    info_y: Option<f32>,
    /// Lower end of the list.
    list_bottom: f32,
}

/// Buttons sit at the bottom edge. When the height is short, first the info line goes, then
/// the list; the buttons never move above `top` (tabs and search field stay uncovered).
fn bottom_layout(top: f32, bottom: f32, btn_block: f32, row_h: f32) -> BottomLayout {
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
fn paint_buttons(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    y: f32,
    slots: &[(f32, usize)],
    widths: &[f32],
    id: BlockId,
    view: &mut ConnView,
    cx: &ListCtx,
    buttons: &[Btn],
    active: bool,
    modal: bool,
    out: &mut Painted,
) {
    let mut clicked = None;
    for (i, b) in buttons.iter().enumerate() {
        let (dx, row) = slots[i];
        let w = widths[i];
        let r = Rect::from_min_size(
            pos2(
                inner.min.x + dx,
                y + row as f32 * (sc(BTN_H) + sc(BTN_ROW_GAP)),
            ),
            vec2(w, sc(BTN_H)),
        );
        let keyboard = active && view.focus == crate::connview::Focus::Buttons(i);
        if button(
            ui,
            p,
            r,
            Id::unique(("conn-btn", id, i)),
            &b.label,
            b.enabled,
            b.danger,
            keyboard,
            !modal,
        ) {
            clicked = Some(b.act);
        }
    }
    if let Some(act) = clicked
        && let Some(c) = view.activate(act, cx)
    {
        out.cmds.push(c);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_list(
    ui: &egui::Ui,
    p: &egui::Painter,
    list: Rect,
    id: BlockId,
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
            DIM_TEXT.c(),
            (list.width() - sc(16.0)).max(40.0),
        );
        lp.galley(list.min + vec2(sc(8.0), sc(6.0)), g, DIM_TEXT.c());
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
        if idx == sel {
            lp.rect_filled(r, style::round(style::RADIUS_SM), SELECTED_BG);
        } else if resp.hovered() && !modal {
            lp.rect_filled(r, style::round(style::RADIUS_SM), HOVER_BG);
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
            Some(MRow::Tag { name, .. }) => {
                let hit = Rect::from_min_size(r.min, vec2(sc(FOLD_W) + sc(10.0), r.height()))
                    .intersect(list);
                Some((
                    name.clone(),
                    ui.interact(hit, Id::unique(("conn-gfold", id, idx)), Sense::CLICK),
                ))
            }
            _ => None,
        };
        let group_folded_now = tag_hit.as_ref().is_some_and(|(_, h)| h.clicked());
        if let Some((name, _)) = &tag_hit
            && group_folded_now
        {
            view.toggle_tag(name);
        }
        let folded_now = group_folded_now || fold_hit.as_ref().is_some_and(|(_, h)| h.clicked());
        if let Some((k, _)) = fold_hit
            && !group_folded_now
            && folded_now
        {
            view.toggle_fold(&k);
        }
        if resp.clicked() && !folded_now {
            view.focus = crate::connview::Focus::List;
            match section {
                Section::Open => view.select_open(idx, cx),
                Section::Manage => view.manage_sel = idx,
                Section::Secrets => {}
            }
            view.info = None;
        }
        let double = resp.double_clicked();
        match section {
            Section::Open => match items.get(idx).copied() {
                Some(OpenItem::Conn(c)) => {
                    if let Some(row) = cx.open.get(c) {
                        let folded = row_key(row).is_some_and(|k| view.folded.contains(k));
                        let (tick, cut) = paint_open_row(&lp, r, row, now, folded);
                        want_tick |= tick;
                        connection_menu(&resp, row, out);
                        if cut || row.ended > 0 {
                            resp.on_hover_t(row_tooltip(row));
                        }
                        if double && !folded_now {
                            out.cmds.push(ConnCmd::OpenBlock(row.target.clone()));
                        }
                    }
                }
                Some(OpenItem::Session(c, si)) => {
                    if let Some(row) = cx.open.get(c)
                        && let Some(sess) = row.children.get(si)
                    {
                        if let Some(tip) = paint_session_row(&lp, r, sess) {
                            resp.clone().on_hover_t(tip);
                        }
                        // A click acts at once: attaches a new block, or goes to the open one.
                        if resp.clicked()
                            && let Some(cmd) = ConnView::session_cmd(row, sess)
                        {
                            out.cmds.push(cmd);
                        }
                        let mut ask = None;
                        resp.context_menu(|ui| {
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
                            view.select_open(idx, cx);
                            view.confirm = ask;
                        }
                    }
                }
                None => {}
            },
            Section::Secrets => {}
            Section::Manage => match mrows.get(idx) {
                Some(MRow::Entry { idx: i, depth }) => {
                    if let Some(item) = cx.manage.get(*i) {
                        paint_manage_row(&lp, r, item, *depth);
                        if let Some(Target::Ssh { name, key }) = item.target() {
                            ssh_menu(&resp, &name, key.as_ref(), None, out);
                        }
                        if double && let Some(t) = item.target() {
                            out.cmds.push(ConnCmd::OpenBlock(t));
                        }
                    }
                }
                Some(MRow::Tag {
                    name,
                    count,
                    folded,
                }) => {
                    paint_tag_row(&lp, r, name, *count, *folded);
                    if double && !group_folded_now {
                        view.toggle_tag(name);
                    }
                    let mut act = None;
                    resp.context_menu(|ui| {
                        if ui.button_t(t::conn::menu_open_all()).clicked() {
                            act = Some(BtnAct::OpenAll);
                            ui.close();
                        }
                        let fold = if *folded {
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
                        view.manage_sel = idx;
                        if let Some(c) = view.activate(a, cx) {
                            out.cmds.push(c);
                        }
                    }
                }
                None => {}
            },
        }
    }
    // A scroll bar thumb when not everything fits.
    if n > visible {
        let track = Rect::from_min_max(pos2(list.max.x - sc(4.0), list.min.y), list.max);
        let th = (track.height() * visible as f32 / n as f32).max(16.0);
        let ty = track.min.y + (track.height() - th) * first as f32 / (n - visible) as f32;
        lp.rect_filled(
            Rect::from_min_size(pos2(track.min.x, ty), vec2(sc(4.0), th)),
            2.0,
            Tok(AppColor::Scrollbar).c(),
        );
    }
    if want_tick {
        // Durations show seconds: look again in a second (only while this block is drawn).
        out.wait = Some(Duration::from_secs(1));
    }
}

/// Tone of the status chip of an open connection.
fn link_tone(l: Link) -> Tone {
    match l {
        Link::Up => Tone::Ok,
        Link::Busy => Tone::Warn,
        Link::Down => Tone::Err,
    }
}

/// What of the right-hand columns of an "Open" row fits next to the status chip.
#[derive(Debug, Clone, Copy, PartialEq)]
enum BlocksFit {
    Full,
    /// Shortened with an ellipsis to at most this width.
    Cut(f32),
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct OpenRowFit {
    duration: bool,
    blocks: BlocksFit,
}

/// `room`: width left for duration column and block count after the minimum chip and the title;
/// `dur_col`: the duration column with its gap; `blocks_w`: natural width of the block count. The
/// duration goes first when it is tight, then the block count is shortened, then dropped.
fn open_row_fit(room: f32, dur_col: f32, gap: f32, blocks_w: f32) -> OpenRowFit {
    let blocks_col = blocks_w.max(60.0) + gap;
    let mut room = room;
    let duration = room >= dur_col + blocks_col;
    if duration {
        room -= dur_col;
    }
    let blocks = if blocks_col <= room {
        BlocksFit::Full
    } else if room - gap >= 30.0 {
        BlocksFit::Cut(room - gap)
    } else {
        BlocksFit::Hidden
    };
    OpenRowFit { duration, blocks }
}

/// Returns `true` if the row shows a running duration. Layout from the right: duration, block
/// count, status chip (never clipped); title and detail share the rest and are clipped.
/// The second value tells that the status text was shortened (the row gets a tooltip).
fn paint_open_row(
    p: &egui::Painter,
    r: Rect,
    row: &OpenRow,
    now: Instant,
    folded: bool,
) -> (bool, bool) {
    let cy = r.center().y;
    if !row.children.is_empty() {
        // The tree of sessions below: a triangle that points right when folded, down when unfolded.
        let c = pos2(r.min.x + sc(FOLD_W) / 2.0, cy);
        let pts = if folded {
            vec![
                c + vec2(-sc(2.5), -sc(4.0)),
                c + vec2(-sc(2.5), sc(4.0)),
                c + vec2(sc(3.0), 0.0),
            ]
        } else {
            vec![
                c + vec2(-sc(4.0), -sc(2.5)),
                c + vec2(sc(4.0), -sc(2.5)),
                c + vec2(0.0, sc(3.0)),
            ]
        };
        p.add(egui::Shape::convex_polygon(pts, DIM_TEXT.c(), Stroke::NONE));
    }
    p.circle_filled(
        pos2(r.min.x + sc(FOLD_W) + sc(8.0), cy),
        sc(4.5),
        link_color(row.link),
    );
    let right_edge = r.max.x - sc(10.0);
    let gap = sc(10.0);
    let left_min = r.min.x + sc(FOLD_W) + sc(22.0);
    let mut right = right_edge;
    let mut ticking = false;
    let mut cut = false;
    // Width the right-hand parts may take together; the title keeps a minimum. Nothing may
    // cover the title or the dot: when it is tight the running time goes first, then the
    // block count is shortened (or dropped), the status chip is shortened last.
    let budget = (right_edge - left_min - sc(90.0)).max(0.0);
    let chip_pad = style::chip_width(p, &Text::data(String::new()));
    let chip_floor = chip_pad + sc(34.0);
    let blocks_full = blocks_text(row).resolve();
    let blocks_w = text_width(p, &blocks_full, 12.5);
    let since_text = row
        .since
        .map(|since| format_duration(now.saturating_duration_since(since)));
    let dur_col = since_text
        .as_ref()
        .map_or(sc(80.0), |d| text_width(p, d, 12.5).max(70.0) + gap);
    let fit = open_row_fit(budget - chip_floor - gap, dur_col, gap, blocks_w);
    if fit.duration {
        if let Some(d) = &since_text {
            let g = p.layout_no_wrap_data(d, font(12.5), DIM_TEXT.c());
            // Fixed width column so that the other columns do not jump while the time counts.
            p.galley(
                pos2(right - g.size().x, cy - g.size().y / 2.0),
                g,
                DIM_TEXT.c(),
            );
            ticking = true;
        }
        right -= dur_col;
    } else {
        cut |= since_text.is_some();
    }
    let blocks_shown = match fit.blocks {
        BlocksFit::Full => blocks_full.clone(),
        BlocksFit::Cut(w) => {
            cut = true;
            fit_text(p, &blocks_full, 12.5, w)
        }
        BlocksFit::Hidden => {
            cut = true;
            String::new()
        }
    };
    if !blocks_shown.is_empty() {
        let bg = p.layout_no_wrap_data(&blocks_shown, font(12.5), DIM_TEXT.c());
        let col_w = bg.size().x.max(if fit.blocks == BlocksFit::Full {
            60.0
        } else {
            0.0
        });
        p.galley(
            pos2(right - bg.size().x, cy - bg.size().y / 2.0),
            bg,
            DIM_TEXT.c(),
        );
        right -= col_w + gap;
    }
    // The status chip takes what is left after a minimum for the title.
    let chip_max = (right - left_min - sc(90.0)).max(chip_floor) - chip_pad;
    let full_status = row.status.resolve();
    let status = fit_text(p, &full_status, style::CHIP_FONT, chip_max);
    cut |= status != full_status;
    let chip = style::paint_chip_right(p, right, cy, &Text::data(status), link_tone(row.link));
    let text_right = chip.min.x - sc(10.0);
    let clip = Rect::from_min_max(
        pos2(r.min.x + sc(FOLD_W) + sc(12.0), r.min.y),
        pos2(text_right, r.max.y),
    );
    let tp = p.with_clip_rect(clip.intersect(r));
    let title = tp.layout_no_wrap_data(&row.title, font(14.0), HEADER_TEXT.c());
    let tx = left_min;
    let tw = title.size().x;
    tp.galley(pos2(tx, cy - title.size().y / 2.0), title, HEADER_TEXT.c());
    tp.text_t(
        pos2(tx + tw + sc(8.0), cy),
        Align2::LEFT_CENTER,
        Text::data(row.detail.clone()),
        font(12.0),
        MUTED.c(),
    );
    (ticking, cut)
}

/// Width of the fold triangle's column in the "Offen" rows.
const FOLD_W: f32 = 20.0;

/// The context menu of an SSH connection (a row of "Offen" or an entry of "Verwalten"): "Dauerhafte Sitzungen
/// anzeigen", "Alle beenden …", "Helfer entfernen …" (`sessmanage.rs`). `installed`: `Some(false)` when the
/// helper is known not to be there (then it cannot be removed).
fn ssh_menu(
    resp: &egui::Response,
    name: &str,
    key: Option<&ConnectionKey>,
    installed: Option<bool>,
    out: &mut Painted,
) {
    resp.context_menu(|ui| {
        let survey = |purpose| ConnCmd::Survey {
            name: name.to_owned(),
            key: key.cloned(),
            purpose,
        };
        if ui.button_t(t::conn::menu_show_sessions()).clicked() {
            out.cmds.push(survey(Purpose::Show));
            ui.close();
        }
        if ui.button_t(t::conn::menu_end_all_sessions()).clicked() {
            out.cmds.push(survey(Purpose::EndAll));
            ui.close();
        }
        // Not known while the connection is down: the program connects first.
        let can_remove = installed != Some(false);
        let b = ui.add_enabled(
            can_remove,
            tangram_i18n_egui::button(t::conn::menu_remove_helper()),
        );
        if !can_remove {
            b.clone().on_disabled_hover_t(t::conn::tip_no_helper());
        }
        if b.clicked() {
            out.cmds.push(survey(Purpose::Remove));
            ui.close();
        }
    });
}

/// The context menu of a row of "Offen": the menu of an SSH connection.
fn connection_menu(resp: &egui::Response, row: &OpenRow, out: &mut Painted) {
    if let Target::Ssh { name, key } = &row.target {
        ssh_menu(resp, name, key.as_ref(), row.helper, out);
    }
}

/// Which parts at the right of a session row are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowParts {
    run_as: bool,
    open: bool,
    since: bool,
}

/// The title of a session row keeps at least this much room (or its own width if that is less).
const SESSION_TITLE_MIN_W: f32 = 140.0;

/// Which of the parts next to the title of a session row fit in `avail` (width between the title's
/// left edge and the right edge). The title has priority: while it would get less than
/// `SESSION_TITLE_MIN_W` (or its whole width), the parts are dropped: first "als root", then
/// "offen", last the duration. Widths include the gap to the next part; `None`: not present.
fn session_row_parts(
    avail: f32,
    title_w: f32,
    since_w: f32,
    open_w: Option<f32>,
    run_as_w: Option<f32>,
) -> RowParts {
    let need = title_w.min(sc(SESSION_TITLE_MIN_W));
    let mut parts = RowParts {
        run_as: run_as_w.is_some(),
        open: open_w.is_some(),
        since: true,
    };
    let used = |p: &RowParts| {
        (if p.run_as {
            run_as_w.unwrap_or(0.0)
        } else {
            0.0
        }) + (if p.open { open_w.unwrap_or(0.0) } else { 0.0 })
            + (if p.since { since_w } else { 0.0 })
    };
    if avail - used(&parts) >= need {
        return parts;
    }
    parts.run_as = false;
    if avail - used(&parts) >= need {
        return parts;
    }
    parts.open = false;
    if avail - used(&parts) >= need {
        return parts;
    }
    parts.since = false;
    parts
}

/// A durable session below its connection: a branch mark, the title, "offen" when a block shows it, how long it
/// runs. In a narrow block the title keeps its room and the parts at the right are left out;
/// returns the text for the tooltip then.
fn paint_session_row(p: &egui::Painter, r: Rect, s: &crate::connview::SessionRow) -> Option<Text> {
    let cy = r.center().y;
    let x0 = r.min.x + sc(FOLD_W) + sc(8.0);
    let line = Stroke::new(1.0, LINE);
    p.line_segment([pos2(x0, r.min.y), pos2(x0, cy)], line);
    p.line_segment([pos2(x0, cy), pos2(x0 + sc(9.0), cy)], line);
    let title_x = x0 + sc(14.0);
    let g = p.layout_no_wrap_t(s.since.clone(), font(12.5), DIM_TEXT.c());
    let since_w = g.size().x.max(70.0) + sc(10.0);
    let open_w = s
        .open
        .then(|| style::chip_width(p, &t::conn::chip_open()) + sc(8.0));
    let run_as = crate::run_as_ui::chip_for(s.run_as.as_ref());
    let run_as_w = run_as
        .as_ref()
        .map(|(text, _)| style::chip_width(p, text) + sc(8.0));
    let right_edge = r.max.x - sc(10.0);
    let title = s.text();
    let title_w = p
        .layout_no_wrap_t(title.clone(), font(13.5), HEADER_TEXT.c())
        .size()
        .x;
    let parts = session_row_parts(right_edge - title_x, title_w, since_w, open_w, run_as_w);
    let mut right = right_edge;
    if parts.since {
        p.galley(
            pos2(right - g.size().x, cy - g.size().y / 2.0),
            g.clone(),
            DIM_TEXT.c(),
        );
        right -= since_w;
    }
    if parts.open {
        let chip = style::paint_chip_right(p, right, cy, &t::conn::chip_open(), Tone::Info);
        right = chip.min.x - sc(8.0);
    }
    // The user it runs as, like the chip on the block ("als root").
    if parts.run_as
        && let Some((text, tone)) = &run_as
    {
        let chip = style::paint_chip_right(p, right, cy, text, *tone);
        right = chip.min.x - sc(8.0);
    }
    let clip = Rect::from_min_max(pos2(title_x, r.min.y), pos2(right.max(title_x), r.max.y));
    let color = if s.ended { MUTED.c() } else { HEADER_TEXT.c() };
    p.with_clip_rect(clip.intersect(r)).text_t(
        pos2(title_x, cy),
        Align2::LEFT_CENTER,
        title.clone(),
        font(13.5),
        color,
    );
    // What is not drawn (or cut) is named in the tooltip.
    (title_x + title_w > right
        || (s.open && !parts.open)
        || (run_as.is_some() && !parts.run_as)
        || !parts.since)
        .then(|| {
            let mut tip = title.clone();
            if let Some((c, _)) = &run_as {
                tip = t::conn::lines(tip, c.clone());
            }
            if s.open {
                tip = t::conn::lines(tip, t::conn::chip_open());
            }
            t::conn::lines(tip, s.since.clone())
        })
}

/// How far the rows below a tag section move to the right.
const GROUP_INDENT: f32 = 16.0;

/// A tag section row: the fold triangle, the name of the tag and the number of connections in it.
fn paint_tag_row(p: &egui::Painter, r: Rect, name: &str, count: usize, folded: bool) {
    let cy = r.center().y;
    let x0 = r.min.x;
    let c = pos2(x0 + sc(FOLD_W) / 2.0 + sc(4.0), cy);
    let pts = if folded {
        vec![
            c + vec2(-sc(2.5), -sc(4.0)),
            c + vec2(-sc(2.5), sc(4.0)),
            c + vec2(sc(3.0), 0.0),
        ]
    } else {
        vec![
            c + vec2(-sc(4.0), -sc(2.5)),
            c + vec2(sc(4.0), -sc(2.5)),
            c + vec2(0.0, sc(3.0)),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, DIM_TEXT.c(), Stroke::NONE));
    let title = p.layout_no_wrap_data(name, font(14.0), HEADER_TEXT.c());
    let tx = x0 + sc(FOLD_W) + sc(10.0);
    let tw = title.size().x;
    p.galley(pos2(tx, cy - title.size().y / 2.0), title, HEADER_TEXT.c());
    p.text_t(
        pos2(tx + tw + sc(8.0), cy),
        Align2::LEFT_CENTER,
        Text::data(count.to_string()),
        font(12.0),
        MUTED.c(),
    );
}

/// Paints the tags as small chips right to left, the right edge at `right`, never further left than `min_x`
/// (what does not fit is left out). Returns the left edge of what was painted (`right` if nothing).
pub(crate) fn paint_tag_chips(
    p: &egui::Painter,
    right: f32,
    cy: f32,
    tags: &[String],
    min_x: f32,
) -> f32 {
    let mut x = right;
    for tag in tags.iter().rev() {
        let text = Text::data(tag.clone());
        let w = style::chip_width(p, &text);
        if x - w < min_x {
            break;
        }
        let rect = style::paint_chip(p, x - w, cy, &text, Tone::Neutral);
        x = rect.min.x - sc(4.0);
    }
    x
}

fn paint_manage_row(p: &egui::Painter, r: Rect, item: &ManageItem, depth: usize) {
    let cy = r.center().y;
    let title = p.layout_no_wrap_data(&item.entry.name, font(14.0), HEADER_TEXT.c());
    let tw = title.size().x;
    let left = r.min.x
        + sc(10.0)
        + if depth > 0 {
            sc(GROUP_INDENT) * depth as f32 + sc(FOLD_W) - sc(10.0)
        } else {
            0.0
        };
    p.galley(
        pos2(left, cy - title.size().y / 2.0),
        title,
        HEADER_TEXT.c(),
    );
    // The source chip at the right edge.
    let chip = style::paint_chip_right(
        p,
        r.max.x - sc(10.0),
        cy,
        &chip_text(item.entry.source),
        Tone::Source,
    );
    // The tags as chips left of it.
    let tags_left = paint_tag_chips(
        p,
        chip.min.x - sc(6.0),
        cy,
        &item.entry.tags,
        left + tw + sc(12.0),
    );
    let detail_x = (left + tw + sc(12.0)).max(r.min.x + r.width() * 0.30);
    let clip = Rect::from_min_max(pos2(detail_x, r.min.y), pos2(tags_left - sc(8.0), r.max.y));
    p.with_clip_rect(clip.intersect(r)).text_t(
        pos2(detail_x, cy),
        Align2::LEFT_CENTER,
        item.detail.clone(),
        font(12.5),
        MUTED.c(),
    );
}

#[allow(clippy::too_many_arguments)]
/// Extra height under the tags field for the suggested tags.
const FORM_SUGGEST_H: f32 = 22.0;

/// New scroll offset of the form rows: `row` (top, bottom) is brought into view, the result stays
/// within the scrollable range (nothing to scroll when everything fits).
fn form_scroll(offset: f32, total: f32, view_h: f32, row: Option<(f32, f32)>) -> f32 {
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

#[allow(clippy::too_many_arguments)]
fn paint_form(
    ui: &egui::Ui,
    p: &egui::Painter,
    inner: Rect,
    id: BlockId,
    view: &mut ConnView,
    cx: &ListCtx,
    active: bool,
    out: &mut Painted,
) {
    let Some(form) = view.form.as_mut() else {
        return;
    };
    let width = inner.width().min(sc(FORM_MAX_W));
    let left = inner.min.x;
    let mut y = inner.min.y;
    p.text_t(
        pos2(left, y + sc(10.0)),
        Align2::LEFT_CENTER,
        form.title.clone(),
        font(15.5),
        HEADER_TEXT.c(),
    );
    y += sc(26.0);
    let hint = if form.rdp.is_some() {
        t::conn::form_hint_rdp()
    } else if form.source.is_some() && form.name_locked() {
        t::conn::form_hint_overrides()
    } else {
        t::conn::form_hint()
    };
    let g = p.layout_t(hint, font(12.0), DIM_TEXT.c(), width);
    let gh = g.size().y;
    p.galley(pos2(left, y), g, DIM_TEXT.c());
    y += gh + sc(8.0);

    // Buttons at the bottom, the error line above them.
    let btn_y = inner.max.y - sc(BTN_H);
    let err_h = if form.error.is_some() { 22.0 } else { 0.0 };
    let rows_bottom = btn_y - err_h - sc(6.0);
    let view_h = (rows_bottom - y).max(sc(FORM_ROW_H));

    // The tags to suggest below the tags field (a click on one takes it over).
    let suggestions = form.tag_suggestions();
    // Row heights (a field with an error is taller); scroll so the focused row is visible.
    let heights: Vec<f32> = form
        .fields
        .iter()
        .map(|f| {
            sc(FORM_ROW_H)
                + if f.error.is_some() { 16.0 } else { 0.0 }
                + if f.id == crate::connview::FieldId::Tags && !suggestions.is_empty() {
                    sc(FORM_SUGGEST_H)
                } else {
                    0.0
                }
        })
        .collect();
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
    let field_w = (width - sc(FORM_LABEL_W) - if max_off > 0.0 { 10.0 } else { 0.0 }).max(80.0);
    let locked = form.name_locked();
    let cursor = form.cursor;
    let mut focus_field = None;
    // The fields are egui's text fields and drop-downs in an egui `ScrollArea`
    // (wheel, scroll bar and clipping are egui's); every row is laid out (also rows
    // scrolled out of view, clipped), so the ids of the widgets stay the same.
    let mut wui = inputs::child_ui(ui, Id::unique(("conn-form", id)), rows_clip, rows_clip);
    let mut ids = Vec::with_capacity(form.fields.len());
    let mut cursor_id = None;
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
        let field_x = left + sc(FORM_LABEL_W);
        let mut fy = origin.min.y;
        for (i, f) in form.fields.iter_mut().enumerate() {
            let h = heights[i];
            let r = Rect::from_min_size(pos2(field_x, fy), vec2(field_w, sc(FORM_ROW_H) - sc(4.0)));
            let visible = r.max.y > rp.clip_rect().min.y && r.min.y < rp.clip_rect().max.y;
            if visible {
                rp.text_t(
                    pos2(left, fy + (sc(FORM_ROW_H) - sc(4.0)) / 2.0),
                    Align2::LEFT_CENTER,
                    f.label.clone(),
                    font(13.0),
                    DIM_TEXT.c(),
                );
            }
            let readonly = f.id == crate::connview::FieldId::Name && locked;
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
                let field = inputs::Field::new(
                    Id::unique(("conn-field", id, i)),
                    tangram_i18n_egui::hint_text(
                        egui::TextEdit::singleline(&mut f.value).min_size(r.size()),
                        f.placeholder.clone(),
                    ),
                );
                // The password to remember is masked (dots, no copy, no undo history).
                let resp = wui.put(r, if masked { field.password() } else { field });
                if resp.changed() {
                    if f.id == crate::connview::FieldId::Port {
                        f.value.retain(|c| c.is_ascii_digit());
                    }
                    f.error = None;
                }
                resp
            };
            // The read-only name belongs to the form too (it is never wanted, but a click on it must
            // not keep egui's focus away from the form's own Tab order).
            ids.push(resp.id);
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
                        Stroke::new(1.5, ERROR_TEXT),
                        StrokeKind::Inside,
                    );
                }
                if readonly {
                    rp.text_t(
                        r.right_center() - vec2(sc(8.0), 0.0),
                        Align2::RIGHT_CENTER,
                        t::conn::not_editable(),
                        font(11.5),
                        MUTED.c(),
                    );
                }
                if f.id == crate::connview::FieldId::Tags && !suggestions.is_empty() {
                    let cy = fy + sc(FORM_ROW_H) + sc(FORM_SUGGEST_H) / 2.0 - sc(4.0);
                    let mut x = field_x;
                    let mut picked = None;
                    for (k, g) in suggestions.iter().enumerate() {
                        let text = Text::data(g.clone());
                        let w = style::chip_width(&rp, &text);
                        if x + w > field_x + field_w {
                            break;
                        }
                        let rect = style::paint_chip(&rp, x, cy, &text, Tone::Source);
                        let hit = wui.interact(
                            rect,
                            Id::unique(("conn-tag-suggest", id, k)),
                            Sense::CLICK,
                        );
                        if hit.clicked() {
                            picked = Some(g.clone());
                        }
                        x = rect.max.x + sc(6.0);
                    }
                    if let Some(g) = picked {
                        f.value = tangram_config::complete_tag(&f.value, &g);
                        f.error = None;
                    }
                }
                if let Some(e) = &f.error {
                    rp.text_t(
                        pos2(field_x, fy + sc(FORM_ROW_H) - sc(2.0)),
                        Align2::LEFT_TOP,
                        e.clone(),
                        font(12.0),
                        ERROR_TEXT.c(),
                    );
                }
            }
            fy += h;
        }
    });
    form.scroll_y = shown.state.clamped_offset().y;
    // A click into the read-only name keeps the keyboard there (to select and copy) until the
    // form's keyboard position moves (Tab).
    let last_cursor_id = Id::unique(("conn-form-cursor", id));
    let moved = ui.ctx().data(|d| d.get_temp::<usize>(last_cursor_id)) != Some(cursor);
    ui.ctx().data_mut(|d| d.insert_temp(last_cursor_id, cursor));
    let on_name = locked
        && ids
            .first()
            .is_some_and(|&n| ui.ctx().memory(|m| m.has_focus(n)));
    let want = match cursor_id {
        _ if active && on_name && !moved => inputs::Want::Keep,
        Some(w) if active && focus_field.is_none() => inputs::Want::Field(w),
        _ if focus_field.is_some() => inputs::Want::Keep,
        _ => inputs::Want::Nothing,
    };
    inputs::sync_focus(ui.ctx(), Id::unique(("conn-form", id)), &ids, want);
    if let Some(e) = &form.error {
        p.with_clip_rect(Rect::from_min_size(
            pos2(left, rows_bottom + sc(2.0)),
            vec2(inner.width(), err_h),
        ))
        .text_t(
            pos2(left, rows_bottom + sc(12.0)),
            Align2::LEFT_CENTER,
            e.clone(),
            font(12.5),
            ERROR_TEXT.c(),
        );
    }
    // Buttons.
    let save_pos = form.save_position();
    let mut outcome = None;
    let mut x = left;
    for (j, label) in [t::conn::btn_save(), t::conn::btn_cancel()]
        .into_iter()
        .enumerate()
    {
        let w = text_width(p, &label.resolve(), 13.0) + sc(30.0);
        let r = Rect::from_min_size(pos2(x, btn_y), vec2(w, sc(BTN_H)));
        x += w + sc(8.0);
        let keyboard = active && cursor == save_pos + j;
        if button(
            ui,
            p,
            r,
            Id::unique(("conn-form-btn", id, j)),
            &label,
            true,
            false,
            keyboard,
            true,
        ) {
            outcome = Some(if j == 0 {
                FormOutcome::Save
            } else {
                FormOutcome::Cancel
            });
        }
    }
    if let Some(i) = focus_field {
        form.cursor = i;
        if form.name_locked() && i == 0 {
            form.cursor = 1;
        }
    }
    if let Some(o) = outcome
        && let Some(c) = view.form_outcome(o, cx)
    {
        out.cmds.push(c);
    }
}

fn paint_confirm(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    id: BlockId,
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
    let text = p.layout_t(
        c.text.clone(),
        font(13.5),
        HEADER_TEXT.c(),
        width - sc(28.0),
    );
    let height = text.size().y + sc(28.0) + sc(BTN_H) + sc(20.0);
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
    p.galley(pos2(rect.min.x + sc(14.0), ty), text, HEADER_TEXT.c());
    let mut x = rect.min.x + sc(14.0);
    let y = ty + th + sc(14.0);
    let labels = [c.ok_label.clone(), t::conn::btn_cancel()];
    let cursor = c.cursor;
    let mut answer = None;
    for (j, label) in labels.into_iter().enumerate() {
        let w = text_width(p, &label.resolve(), 13.0) + sc(30.0);
        let r = Rect::from_min_size(pos2(x, y), vec2(w, sc(BTN_H)));
        x += w + sc(8.0);
        if button(
            ui,
            p,
            r,
            Id::unique(("conn-confirm-btn", id, j)),
            &label,
            true,
            j == 0,
            cursor == j,
            true,
        ) {
            answer = Some(j == 0);
        }
    }
    if let Some(yes) = answer
        && let Some(cmd) = view.confirm_answer(yes)
    {
        out.cmds.push(cmd);
    }
}

/// Height of a row of the list of sessions.
const SESSIONS_ROW_H: f32 = 30.0;

/// The list of the durable sessions of one connection over the block (`sesslist.rs`): one row per session with
/// the title, the user it runs as, "offen"/"angehängt" and the start time; below it the buttons "In neuem Block
/// öffnen" (or "Zum Block"), "Beenden …", "Alle beenden …" and "Schließen". Over a question it takes no input.
fn paint_sessions(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    id: BlockId,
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
        HEADER_TEXT.c(),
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
            lp.rect_filled(r, style::round(style::RADIUS_SM), SELECTED_BG);
        } else if resp.hovered() && !asking {
            lp.rect_filled(r, style::round(style::RADIUS_SM), HOVER_BG);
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
        let g = lp.layout_no_wrap_t(row.started.clone(), font(12.0), DIM_TEXT.c());
        lp.galley(
            pos2(right - g.size().x, cy - g.size().y / 2.0),
            g.clone(),
            DIM_TEXT.c(),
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
            if row.row.ended {
                MUTED.c()
            } else {
                HEADER_TEXT.c()
            },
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
        (PanelAct::EndAll, t::conn::menu_end_all_sessions()),
        (PanelAct::Close, t::conn::btn_close()),
    ];
    let mut x = rect.min.x + sc(14.0);
    let y = rect.max.y - footer_h + sc(10.0);
    let mut chosen = None;
    for (j, (act, label)) in acts.iter().enumerate() {
        let w = text_width(&pp, &label.resolve(), 13.0) + sc(30.0);
        let r = Rect::from_min_size(pos2(x, y), vec2(w, sc(BTN_H)));
        x += w + sc(8.0);
        if button(
            ui,
            &pp,
            r,
            Id::unique(("conn-sessions-btn", id, j)),
            label,
            panel.enabled(*act),
            false,
            false,
            !asking,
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
fn paint_tab_choice(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    id: BlockId,
    view: &mut ConnView,
    out: &mut Painted,
) {
    let Some(c) = view.tab_choice.as_mut() else {
        return;
    };
    match paint_choice(ui, p, body, id, c) {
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
    id: BlockId,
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
        HEADER_TEXT.c(),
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
                    p.rect_filled(r, style::round(style::RADIUS_SM), SELECTED_BG);
                } else if resp.hovered() {
                    p.rect_filled(r, style::round(style::RADIUS_SM), HOVER_BG);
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
                        HEADER_TEXT.c(),
                    );
                    if t.active {
                        p.text_t(
                            r.right_center() - vec2(sc(8.0), 0.0),
                            Align2::RIGHT_CENTER,
                            t::conn::tab_active(),
                            small.clone(),
                            MUTED.c(),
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

// ----- the app side -----------------------------------------------------------------------------

/// State key of the view in the status bar popup (never a real block id).
pub(crate) const POPUP_CONN: BlockId = BlockId(u64::MAX);
/// State key of the view in the settings section.
pub(crate) const SETTINGS_CONN: BlockId = BlockId(u64::MAX - 1);
/// State of the tab "Geheimnisse" of one connections block: the section's own state and the
/// rows for its messages.
pub(crate) struct SecretsTab {
    state: crate::settings::secrets::State,
    rows: crate::settings::Rows,
}

/// Size of the status bar popup (about a medium block).
const POPUP_W: f32 = 640.0;
const POPUP_H: f32 = 420.0;

impl TangramApp {
    /// The open connections, for the block and the status bar.
    pub(crate) fn open_rows(&self) -> Vec<OpenRow> {
        let mut ssh: BTreeMap<ConnectionKey, SshInfo> = BTreeMap::new();
        let mut wsl: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for (id, b) in &self.blocks {
            if let (Some(key), Some(s)) = (b.connection(), b.ssh.as_ref()) {
                let info = ssh.entry(key).or_insert_with(|| SshInfo {
                    name: s.name.clone(),
                    blocks: 0,
                    ended: 0,
                });
                info.blocks += 1;
                if matches!(s.slot.status(), Some(ShellStatus::Exited(_))) {
                    info.ended += 1;
                }
            }
            if let Some(BlockSpec::Terminal {
                connection: Connection::Wsl { distro },
                ..
            }) = self.session.spec(*id)
            {
                let e = wsl.entry(distro.clone()).or_default();
                e.0 += 1;
                if b.is_running() {
                    e.1 += 1;
                }
            }
        }
        let mut rows = open_rows(&self.remote.states, &self.remote.since, &ssh, &wsl);
        // RDP blocks per connection.
        rows.extend(crate::connview::rdp_rows(&self.rdp_open_info()));
        let waiting = self.waiting_blocks();
        for r in &mut rows {
            if let crate::connview::Target::Ssh { key: Some(k), .. } = &r.target {
                // Remote views count as blocks of their connection.
                r.views = self.view_blocks_on(k).len();
                // A restored command waiting for Enter holds the connection and counts as its block.
                let n = waiting.get(k).copied().unwrap_or(0);
                r.background = self.background_of(k);
                count_waiting(r, n);
            }
        }
        rows
    }

    /// Blocks that run WSL distribution `distro`.
    pub(crate) fn blocks_of_wsl(&self, distro: &str) -> Vec<BlockId> {
        self.blocks
            .keys()
            .copied()
            .filter(|id| {
                matches!(
                    self.session.spec(*id),
                    Some(BlockSpec::Terminal { connection: Connection::Wsl { distro: d }, .. })
                        if d.eq_ignore_ascii_case(distro)
                )
            })
            .collect()
    }

    /// Runs `f` with the state of connections block `id` and the data its lists show.
    fn with_conn<R>(
        &mut self,
        id: BlockId,
        f: impl FnOnce(&mut ConnView, &ListCtx) -> R,
    ) -> Option<R> {
        let mut view = self.conn_views.remove(&id)?;
        if view.wsl.is_none() {
            // The registry is read when the block is first used, never at program start.
            view.wsl = Some(tangram_config::list_wsl_distributions());
        }
        let mut open = self.open_rows();
        // The durable sessions below each connection (asked in the background, never blocks).
        self.add_session_tree(&mut open);
        // "Verbindungen auf Tabs verteilen": in the block and the status bar popup, not in the settings.
        let spread =
            id != SETTINGS_CONN && self.can_spread_connections((id != POPUP_CONN).then_some(id));
        let mut manage = manage_items(
            &self.config.shells,
            view.wsl.as_deref().unwrap_or(&[]),
            &self.config.connections,
        );
        let secrets = &mut self.remote.secrets;
        crate::connview::mark_remembered(&mut manage, &self.config.connections, |u, h, p| {
            secrets.has_password(u, h, p)
        });
        // RDP entries with a remembered password (the listing is cached for a moment).
        let rdp_has = self.remote.secrets.rdp_remembered();
        crate::connview::mark_remembered_rdp(&mut manage, |name| rdp_has.iter().any(|n| n == name));
        let rdp_known_hosts = self.config.paths.rdp_known_hosts_file();
        let rdp_one_shot_passwords = self.rdp.one_shot_passwords.names();
        let secret_names = self.remote.secrets.named();
        let visible = filter_manage(&manage, &view.search);
        let validate = ValidateCtx {
            own_names: self
                .config
                .connections
                .own
                .ssh
                .iter()
                .map(|e| e.name.clone())
                .collect(),
            rdp_names: self
                .config
                .connections
                .own
                .rdp
                .iter()
                .map(|e| e.name.clone())
                .collect(),
            themes: self
                .config
                .themes
                .names()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };
        let cx = ListCtx {
            open: &open,
            manage: &manage,
            visible: &visible,
            validate: &validate,
            connections: &self.config.connections,
            secret_names: &secret_names,
            rdp_known_hosts: &rdp_known_hosts,
            rdp_one_shot_passwords: &rdp_one_shot_passwords,
            spread,
        };
        view.clamp(&cx);
        if let Some(p) = view.sessions.as_mut() {
            self.fill_session_panel(p);
        }
        let r = f(&mut view, &cx);
        self.conn_views.insert(id, view);
        Some(r)
    }

    /// The tab "Geheimnisse" of connections view `id`: the settings section, drawn into `rect` (`None`:
    /// the tab is not shown; what was typed there is dropped).
    pub(crate) fn paint_conn_secrets(&mut self, ui: &egui::Ui, id: BlockId, rect: Option<Rect>) {
        let Some(rect) = rect else {
            self.drop_conn_secrets(ui.ctx(), id);
            return;
        };
        let mut tab = self.conn_secrets.remove(&id).unwrap_or_else(|| SecretsTab {
            state: crate::settings::secrets::State::at_place(id.0),
            rows: crate::settings::Rows::default(),
        });
        let mut effects = Vec::new();
        {
            let mut cx = crate::settings::Cx {
                config: &self.config,
                rows: &mut tab.rows,
                fonts: &self.settings_ui.fonts,
                effects: &mut effects,
                secrets: &mut self.remote.secrets,
            };
            crate::settings::secrets_tab(ui, rect, id.0, &mut cx, &mut tab.state);
        }
        self.conn_secrets.insert(id, tab);
        for e in effects {
            // Only a written configuration file matters here: reload it.
            if matches!(e, crate::settings::Effect::Changed)
                && let Some(w) = &self.watcher
            {
                w.check_now();
            }
        }
        ui.ctx().request_repaint();
    }

    /// Forgets the state (and what was typed) of the tab "Geheimnisse" of view `id`.
    pub(crate) fn drop_conn_secrets(&mut self, ctx: &egui::Context, id: BlockId) {
        if let Some(mut tab) = self.conn_secrets.remove(&id) {
            tab.state.forget_inputs(ctx);
        }
    }

    /// Draws the body of connections block `g`.
    pub(crate) fn conn_body(
        &mut self,
        ui: &egui::Ui,
        g: &crate::tiles::BlockGeom,
        focused: bool,
        now: Instant,
    ) -> Option<Duration> {
        // The view's text fields only keep egui's focus while the block has the keyboard.
        let active =
            focused && self.win.focused && self.views_have_keyboard() && !self.win.status_popup;
        let painted = self.with_conn(g.id, |view, cx| {
            paint(ui, g.body, g.id, view, cx, active, now, true)
        })?;
        self.paint_conn_secrets(ui, g.id, painted.secrets);
        if painted.pressed
            && let Some(t) = self.tab_mut()
        {
            let _ = t.focus(g.id);
        }
        if !painted.cmds.is_empty() {
            self.pending_conn
                .extend(painted.cmds.into_iter().map(|c| (Some(g.id), c)));
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
        // No repaints while the window is minimised.
        painted.wait.filter(|_| !self.win.minimized)
    }

    /// A key for the connections block with the keyboard focus. Returns whether the key was used (handled or
    /// run as a shortcut); `false`: it arrives as typed text (letters, digits, Space in the list).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn conn_key(
        &mut self,
        id: BlockId,
        key: egui::Key,
        physical: Option<egui::Key>,
        mods: egui::Modifiers,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        now: Instant,
    ) -> bool {
        if self.win.field_focus {
            // A text field or drop-down of the view has the keyboard.
            let altgr =
                mods.ctrl && mods.alt && crate::keys::ctrl_alt_char(physical, mods.shift).is_some();
            if altgr || inputs::field_uses(key, mods) {
                return true;
            }
            let form = self.conn_views.get(&id).is_some_and(|v| v.form.is_some());
            let on_secrets = self
                .conn_views
                .get(&id)
                .is_some_and(|v| v.section == Section::Secrets);
            // The fields of the tab "Geheimnisse" are egui's: all keys stay with them.
            if !on_secrets && field_key_to_view(key, mods, form, self.win.popup_open) {
                self.win.suppress_text = true;
                let cmd = self.with_conn(id, |v, cx| v.key(key, mods, cx)).flatten();
                if let Some(c) = cmd {
                    self.pending_conn.push((Some(id), c));
                    (self.waker)();
                }
            } else if crate::keys::view_passes_to_shortcuts(key, mods) && id != POPUP_CONN {
                self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
            }
            return true;
        }
        if mods.ctrl
            && mods.alt
            && let Some(c) = crate::keys::ctrl_alt_char(physical, mods.shift)
        {
            // AltGr character (e.g. the at sign on German keyboards).
            if let Some(v) = self.conn_views.get_mut(&id) {
                v.text(&c.to_string());
            }
            self.win.suppress_text = true;
            return true;
        }
        let paste = (mods.ctrl && !mods.alt && key == egui::Key::V)
            || (mods.shift && key == egui::Key::Insert);
        if paste {
            self.win.suppress_text = true;
            let text = self.clipboard.as_mut().and_then(|cb| cb.get_text().ok());
            if let (Some(text), Some(v)) = (text, self.conn_views.get_mut(&id)) {
                v.text(&text);
            }
            return true;
        }
        let modal = self
            .conn_views
            .get(&id)
            .is_some_and(|v| v.form.is_some() || v.is_modal());
        let on_secrets = self
            .conn_views
            .get(&id)
            .is_some_and(|v| v.section == Section::Secrets);
        let list_key = if on_secrets {
            secrets_tab_key(key, mods)
        } else {
            conn_handles_key(key, mods, modal)
        };
        if list_key {
            self.win.suppress_text = true;
            let cmd = self.with_conn(id, |v, cx| v.key(key, mods, cx)).flatten();
            if let Some(c) = cmd {
                self.pending_conn.push((Some(id), c));
                (self.waker)();
            }
        } else if crate::keys::view_passes_to_shortcuts(key, mods) && id != POPUP_CONN {
            // Like the view blocks: Ctrl/Alt combos and function keys run shortcuts.
            self.overlay_shortcut(key, physical, mods, area, m, ppp, now);
        } else {
            return false;
        }
        true
    }

    /// Opens the connections popup of the status bar with a fresh view.
    pub(crate) fn open_status_popup(&mut self) {
        self.conn_views
            .insert(POPUP_CONN, crate::connview::ConnView::default());
        self.win.status_popup = true;
    }

    pub(crate) fn close_status_popup(&mut self) {
        self.conn_secrets.remove(&POPUP_CONN);
        self.win.status_popup = false;
        self.conn_views.remove(&POPUP_CONN);
    }

    /// The connections popup above the status bar: the view of the block, drawn over the
    /// blocks (rounded, with a shadow); it closes with a click next to it (Esc: `input.rs`).
    pub(crate) fn paint_status_popup(
        &mut self,
        ui: &egui::Ui,
        bar: Rect,
        area: Rect,
        now: Instant,
    ) -> Option<Duration> {
        if !self.win.status_popup {
            return None;
        }
        let button = self.win.status_button?;
        let w = POPUP_W.min(area.width() - 8.0).max(200.0);
        let h = POPUP_H.min(bar.min.y - area.min.y - 8.0).max(160.0);
        let x = button.min.x.min(bar.max.x - w - 4.0).max(bar.min.x + 4.0);
        let rect = Rect::from_min_size(pos2(x, bar.min.y - h - sc(4.0)), vec2(w, h));
        let shape = style::round(style::RADIUS);
        let p = ui.painter();
        p.add(
            egui::epaint::Shadow {
                offset: [0, 4],
                blur: 18,
                spread: 2,
                color: Tok(AppColor::Shadow).c(),
            }
            .as_shape(rect, shape),
        );
        p.rect_filled(rect, shape, BG);
        p.rect_stroke(rect, shape, Stroke::new(1.0, LINE), StrokeKind::Inside);
        // The views below get no pointer input through the popup.
        crate::menu::shield_pointer(ui, rect);
        let painted = self.with_conn(POPUP_CONN, |view, cx| {
            paint(ui, rect, POPUP_CONN, view, cx, true, now, false)
        })?;
        self.paint_conn_secrets(ui, POPUP_CONN, painted.secrets);
        self.win.overlays.push(rect);
        // Lists and menus of the popup's fields may reach out of it: presses there stay inside.
        let lists = inputs::popup_rects(ui.ctx());
        let pressed_outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|pos| {
                    !rect.contains(pos)
                        && !button.contains(pos)
                        && !lists.iter().any(|l| l.contains(pos))
                })
        });
        if pressed_outside {
            self.close_status_popup();
            return None;
        }
        if !painted.cmds.is_empty() {
            self.pending_conn
                .extend(painted.cmds.into_iter().map(|c| (Some(POPUP_CONN), c)));
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
        painted.wait.filter(|_| !self.win.minimized)
    }

    /// The connections view inside the settings section (`rect` reserved by the section).
    pub(crate) fn paint_settings_connections(&mut self, ui: &mut egui::Ui, rect: Rect, clip: Rect) {
        self.conn_views
            .entry(SETTINGS_CONN)
            .or_insert_with(|| crate::connview::ConnView {
                // The secrets have their own section next to this view.
                no_secrets_tab: true,
                ..Default::default()
            });
        let visible = rect.intersect(clip);
        if visible.width() < 40.0 || visible.height() < 40.0 {
            return;
        }
        // The view is laid out in its whole rectangle (also where the page is scrolled and only
        // a part shows); drawing and pointer are limited to the visible part.
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.set_clip_rect(visible);
        let ui = &child;
        ui.painter_at(visible)
            .rect_filled(visible, style::round(style::RADIUS_SM), BG);
        let active = self.win.focused;
        let now = Instant::now();
        let Some(painted) = self.with_conn(SETTINGS_CONN, |view, cx| {
            paint(ui, rect, SETTINGS_CONN, view, cx, active, now, false)
        }) else {
            return;
        };
        if !painted.cmds.is_empty() {
            self.pending_conn
                .extend(painted.cmds.into_iter().map(|c| (Some(SETTINGS_CONN), c)));
        }
        if let Some(w) = painted.wait.filter(|_| !self.win.minimized) {
            ui.ctx().request_repaint_after(w);
        }
        ui.ctx().request_repaint_of(ViewportId::ROOT);
    }

    /// The connections section of the settings tab has the keyboard: it is shown and no
    /// egui widget (search field, ...) has the focus, other than a field of the view itself.
    pub(crate) fn settings_connections_keys(&self, ctx: &egui::Context) -> bool {
        self.win.focused
            && self.settings_tab_active()
            && self.tab_id().is_some_and(|t| {
                self.settings_ui.views.get(&t).is_some_and(|v| {
                    v.section == crate::settings::SectionId::Connections
                        && v.query.trim().is_empty()
                })
            })
            && (ctx.memory(|m| m.focused()).is_none() || owns_focus(ctx, SETTINGS_CONN))
            && self.conn_views.contains_key(&SETTINGS_CONN)
    }

    /// Opens a new block with the connection of `target` in the active tab and focuses it.
    pub(crate) fn open_target_block(&mut self, target: &Target, area: Rect, m: &Metrics, ppp: f32) {
        let follow = self.rdp_opening(&OpenWhat::Target(target.clone()));
        let spec = target.spec();
        self.open_spec_in(self.win.id, spec, follow, area, m, ppp);
    }

    /// The spec of a block that shows `what`. A session attaches as the user it runs as.
    fn spec_of(&self, what: &OpenWhat) -> BlockSpec {
        match what {
            OpenWhat::Target(t) => t.spec(),
            OpenWhat::Session { name, key, id } => {
                crate::durable_ui::attach_spec(name.clone(), id.clone(), self.session_user(key, id))
            }
            // A group opens one block per target (`open_group_in`), never through one spec.
            OpenWhat::All { .. } => BlockSpec::Unknown,
            OpenWhat::Spec(spec) => (**spec).clone(),
        }
    }

    /// An RDP block opened from the connections block connects at once (a restored one waits). The mark is part of
    /// the returned follow-up: it goes away when the block does not open.
    fn rdp_opening(&mut self, what: &OpenWhat) -> crate::opentabs::Follow {
        let mut follow = crate::opentabs::Follow::default();
        if let OpenWhat::Target(Target::Rdp(name)) = what {
            self.rdp.autoconnect.insert(name.clone());
            follow.rdp_mark = Some(name.clone());
        }
        follow
    }

    /// "In neuem Block öffnen" (button, Enter, double click, a session of the tree) in connections block `block`:
    /// in the status bar popup and in a tab the block goes to the active tab of that window;
    /// a detached connections block asks for the tab first.
    fn open_from_connections(
        &mut self,
        block: Option<BlockId>,
        what: OpenWhat,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let win = block
            .filter(|b| *b != POPUP_CONN && *b != SETTINGS_CONN)
            .and_then(|b| self.session.locate_block(b))
            .map_or(self.win.id, |(w, _)| w);
        if self.window_is_detached(win) {
            let tabs = crate::tabchoice::tab_dests(&self.session);
            if !tabs.is_empty()
                && let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b))
            {
                v.tab_choice = Some(crate::tabchoice::TabChoice::new(what, tabs));
                v.info = None;
                return;
            }
        }
        // A session attaches next to the active block, like other blocks opened from a block.
        if matches!(what, OpenWhat::Session { .. }) && win == self.win.id {
            self.open_beside(self.spec_of(&what), area, m, ppp);
            return;
        }
        // No tab to choose from (only a settings tab is open): a new tab, as the other ways of opening do.
        let follow = self.rdp_opening(&what);
        self.open_spec_in(win, self.spec_of(&what), follow, area, m, ppp);
    }

    /// Opens `spec` in window `win`: its active tab, or its last tab with blocks, or a new tab; a detached window
    /// sends it to the tab its block came from (`opening`). Never without a word: a failure is a notice.
    fn open_spec_in(
        &mut self,
        win: WindowId,
        spec: BlockSpec,
        follow: crate::opentabs::Follow,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let job = crate::opentabs::OpenJob { spec, follow };
        if win != self.win.id || self.window_is_detached(win) {
            if let Some(ws) = self.windows.get_mut(&win).filter(|_| win != self.win.id) {
                ws.pending_open.push(job);
                ws.bring_to_front = true;
                (self.waker)();
            } else {
                self.open_beside_job(job, area, m, ppp);
            }
            return;
        }
        // Where blocks open in tabs the block goes to the tab of its connection.
        let crate::opentabs::OpenJob { spec, follow } =
            match self.open_by_tab_rule(job, area, m, ppp) {
                crate::opentabs::ByRule::Done(_) => return,
                crate::opentabs::ByRule::NotApplied(job) => *job,
            };
        let recent = self.recent_windows();
        let last = |w: WindowId| self.win_state(w).and_then(|s| s.last_blocks_tab);
        let tab = crate::opening::target(&self.session, win, &last, &recent).and_then(|t| t.tab);
        let created = match tab {
            Some(tab) => {
                if let Some(w) = self.session.window_mut(win)
                    && w.active_tab != Some(tab)
                {
                    let _ = w.activate(tab);
                }
                self.session
                    .add_block_balanced(tab, spec, to_layout(area), GAP)
            }
            None => self.session.add_tab(win, None, spec, true).map(|(_, b)| b),
        };
        match created {
            Ok(id) => {
                let size = self.size_of_block(id, area, m, ppp);
                self.spawn_block(id, size);
                if let Some(t) = self.tab_mut() {
                    let _ = t.focus(id);
                }
                self.win.scroll_to_active = true;
                self.apply_follow(id, &follow);
            }
            Err(e) => {
                self.notify(
                    NoticeSource::Connection,
                    true,
                    // The error of the layout is English text for logs: shown as data.
                    t::conn::open_failed(Text::data(e.to_string())),
                );
                self.drop_follow(&follow);
            }
        }
    }

    /// The tab chosen in a detached connections block: the block opens there and its window comes forward.
    fn open_in_tab(&mut self, block: Option<BlockId>, what: &OpenWhat, dest: &TabDest) {
        let Some(dest_tab) = dest.tab else {
            // Only the choice of a group offers a new tab (`open_group_in`).
            return;
        };
        let here = self.session.window_of_tab(dest_tab);
        if here != Some(dest.window)
            || !self.session.tab(dest_tab).is_some_and(|t| t.holds_blocks())
        {
            self.set_conn_info(block, t::conn::info_tab_gone(), true);
            return;
        }
        if let Some(w) = self.session.window_mut(dest.window) {
            let _ = w.activate(dest_tab);
        }
        // That window's frame opens it (with its sizes) next to its active block and comes to the front.
        self.rdp_opening(what);
        let spec = self.spec_of(what);
        if let Some(ws) = self.win_state_mut(dest.window) {
            // The user chose the tab: no "open in tabs" for this block.
            ws.pending_place.push(spec);
            ws.bring_to_front = true;
            ws.scroll_to_active = true;
        }
        (self.waker)();
    }

    /// "Alle öffnen" on a tag: asks in which tab of the window the blocks go (or "Neuer Tab").
    fn ask_group_tab(&mut self, block: Option<BlockId>, targets: Vec<Target>) {
        // The popup stays open: it shows the choice of the tab (`open_group_in` closes it afterwards).
        let win = block
            .filter(|b| *b != POPUP_CONN && *b != SETTINGS_CONN)
            .and_then(|b| self.session.locate_block(b))
            .map_or(self.win.id, |(w, _)| w);
        // The slim window of a detached block has no tabs: the window worked in last takes them.
        let win = if self.window_is_detached(win) {
            self.recent_windows().first().copied().unwrap_or(win)
        } else {
            win
        };
        let tabs = crate::tabchoice::group_dests(&self.session, win);
        if tabs.is_empty() {
            self.set_conn_info(block, t::conn::info_tab_gone(), true);
            return;
        }
        if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
            v.tab_choice = Some(crate::tabchoice::TabChoice::new_group(
                OpenWhat::All { targets },
                tabs,
            ));
            v.info = None;
        }
    }

    /// The tab was chosen for many connections at once: one block per target there (a new tab for
    /// `dest.tab == None`), then the blocks of the tab are arranged automatically.
    pub(crate) fn open_group_in(
        &mut self,
        block: Option<BlockId>,
        targets: &[Target],
        dest: &TabDest,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        if self.session.window(dest.window).is_none() {
            self.set_conn_info(block, t::conn::info_tab_gone(), true);
            return;
        }
        let mut tab = None;
        if let Some(t) = dest.tab {
            if self.session.window_of_tab(t) != Some(dest.window)
                || !self.session.tab(t).is_some_and(|x| x.holds_blocks())
            {
                self.set_conn_info(block, t::conn::info_tab_gone(), true);
                return;
            }
            if let Some(w) = self.session.window_mut(dest.window) {
                let _ = w.activate(t);
            }
            tab = Some(t);
        }
        let mut created: Vec<BlockId> = Vec::new();
        for target in targets {
            self.rdp_opening(&OpenWhat::Target(target.clone()));
            let spec = target.spec();
            let result = match tab {
                Some(t) => self
                    .session
                    .add_block_balanced(t, spec, to_layout(area), GAP),
                None => self
                    .session
                    .add_tab(dest.window, None, spec, true)
                    .map(|(t, b)| {
                        tab = Some(t);
                        b
                    }),
            };
            match result {
                Ok(id) => created.push(id),
                Err(e) => {
                    self.notify(
                        NoticeSource::Connection,
                        true,
                        // The error of the layout is English text for logs: shown as data.
                        t::conn::open_failed(Text::data(e.to_string())),
                    );
                    break;
                }
            }
        }
        let Some(tab) = tab else {
            return;
        };
        // Arrange first, so every block starts with the size it ends up with.
        let size = tangram_layout::Size::new(area.width(), area.height());
        let _ = self.session.auto_arrange_tab(tab, size);
        for id in &created {
            let size = self.size_of_block(*id, area, m, ppp);
            self.spawn_block(*id, size);
        }
        if dest.window == self.win.id {
            if let (Some(first), Some(t)) = (created.first(), self.tab_mut()) {
                let _ = t.focus(*first);
            }
            self.win.scroll_to_active = true;
        } else if let Some(ws) = self.win_state_mut(dest.window) {
            ws.bring_to_front = true;
            ws.scroll_to_active = true;
        }
        (self.waker)();
    }

    /// Writes the tags and `open_in_tab` of WSL distribution `name` into `connections.toml`.
    fn save_wsl_options(
        &mut self,
        block: Option<BlockId>,
        name: &str,
        tags: &[String],
        open_in_tab: Option<tangram_config::OpenInTab>,
        ctx: &egui::Context,
    ) {
        match tangram_config::set_wsl_options(&self.config.paths, name, tags, open_in_tab) {
            Ok(()) => {
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.form = None;
                }
                self.reload_connections(ctx);
                self.set_conn_info(
                    block,
                    t::conn::info_saved(Text::data(name.to_owned())),
                    false,
                );
            }
            Err(e) => {
                if let Some(f) = block
                    .and_then(|b| self.conn_views.get_mut(&b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(t::conn::err_not_saved(e.text()));
                }
            }
        }
    }

    /// `block:connections`: focuses the connections block of the active tab or opens one.
    pub(crate) fn open_connections_block(&mut self, area: Rect, m: &Metrics, ppp: f32) {
        let Some(tab) = self.tab_id() else {
            return;
        };
        let existing = self.tab().and_then(|t| {
            t.blocks()
                .into_iter()
                .find(|b| self.conn_views.contains_key(b))
        });
        if let Some(id) = existing {
            if let Some(t) = self.tab_mut() {
                let _ = t.focus(id);
            }
            return;
        }
        // A new connections block belongs to this machine: where blocks open in tabs it follows the rule.
        let spec = match self.open_by_tab_rule(BlockSpec::connections().into(), area, m, ppp) {
            crate::opentabs::ByRule::Done(_) => return,
            crate::opentabs::ByRule::NotApplied(job) => job.spec,
        };
        if let Ok(id) = self
            .session
            .add_block_balanced(tab, spec, to_layout(area), GAP)
        {
            let size = self.size_of_block(id, area, m, ppp);
            self.spawn_block(id, size);
            if let Some(t) = self.tab_mut() {
                let _ = t.focus(id);
            }
        }
    }

    /// Runs the commands that blocks and the status bar queued.
    pub(crate) fn run_conn_cmds(&mut self, ctx: &egui::Context, area: Rect, m: &Metrics, ppp: f32) {
        // Connections that ended for "Neu verbinden": their blocks connect again.
        for key in std::mem::take(&mut self.remote.reconnect_ready) {
            for b in self.blocks_on(&key) {
                self.restart_block(b, m, ppp, area);
            }
            // Remote views too (without prompts, like a restored block); with a terminal on it they join its
            // connection. Needed when only a view opened on a connection that was just closed.
            for b in self.view_blocks_on(&key) {
                if let Some(link) = self.views.get(&b).and_then(|st| st.remote()?.link()) {
                    link.connect(false);
                }
            }
        }
        // "Verbinden" in a remote view block: the disconnected SSH terminals of that connection
        // connect with it instead of waiting for Enter.
        let asked = self
            .remote
            .view_connects
            .lock()
            .map(|mut a| std::mem::take(&mut *a))
            .unwrap_or_default();
        for key in asked {
            for b in self.blocks_on(&key) {
                let down = self
                    .blocks
                    .get(&b)
                    .and_then(|v| v.term.as_ref())
                    .and_then(|t| t.exit_status())
                    .is_some_and(|s| s.is_disconnected());
                if down {
                    self.restart_block(b, m, ppp, area);
                }
            }
        }
        let cmds = std::mem::take(&mut self.pending_conn);
        if cmds.is_empty() {
            return;
        }
        for (block, cmd) in cmds {
            self.run_conn_cmd(block, cmd, ctx, area, m, ppp);
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    fn run_conn_cmd(
        &mut self,
        block: Option<BlockId>,
        cmd: ConnCmd,
        ctx: &egui::Context,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        match cmd {
            ConnCmd::OpenBlock(t) => {
                if block == Some(POPUP_CONN) {
                    // The new block must not appear behind the popup.
                    self.close_status_popup();
                }
                self.open_from_connections(block, OpenWhat::Target(t), area, m, ppp);
            }
            ConnCmd::Reconnect(t) => self.reconnect(&t, area, m, ppp),
            ConnCmd::Disconnect(Target::Ssh { key: Some(k), .. }) => {
                self.request_disconnect_key(k);
            }
            ConnCmd::Disconnect(Target::Rdp(name)) => {
                for b in self.rdp_blocks_of(&name) {
                    self.rdp_disconnect(b);
                }
            }
            ConnCmd::Disconnect(_) => {}
            ConnCmd::CancelBackground(k) => self.cancel_background(&k),
            ConnCmd::Spread => {
                if block == Some(POPUP_CONN) {
                    self.close_status_popup();
                }
                let from = block.filter(|b| *b != POPUP_CONN && *b != SETTINGS_CONN);
                self.spread_connections(ctx, from, area);
            }
            ConnCmd::DisconnectAll => {
                // RDP sessions end without a question: the Windows session stays on the server.
                let rdp: Vec<BlockId> = self.rdp.blocks.keys().copied().collect();
                for b in rdp {
                    self.rdp_disconnect(b);
                }
                let keys: Vec<ConnectionKey> = self
                    .remote
                    .states
                    .iter()
                    .filter(|(_, s)| s.is_live())
                    .map(|(k, _)| k.clone())
                    .collect();
                if !keys.is_empty() {
                    self.request_disconnect_all(keys);
                }
            }
            ConnCmd::RefreshWsl => {
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.wsl = Some(tangram_config::list_wsl_distributions());
                }
            }
            ConnCmd::Save {
                entry,
                original,
                remove,
            } => self.save_connection(block, entry, original, remove, ctx),
            ConnCmd::Delete(name) => {
                self.remove_connection(block, &name, t::conn::info_deleted(), ctx);
            }
            ConnCmd::RemoveOverrides(name) => {
                self.remove_connection(block, &name, t::conn::info_overrides_removed(), ctx);
            }
            ConnCmd::ForgetPassword(name) => self.forget_password(block, &name),
            ConnCmd::SaveRdp {
                entry,
                original,
                password,
                one_shot,
                forget_pin,
            } => self.save_rdp(
                block,
                *entry,
                original,
                (&password, &one_shot),
                forget_pin,
                ctx,
            ),
            ConnCmd::DeleteRdp(name) => self.delete_rdp(block, &name, ctx),
            ConnCmd::ForgetRdpPassword(name) => {
                let store = self.remote.secrets.store();
                let result = crate::rdpcred::forget_password(store.as_deref(), &name);
                self.remote.secrets.invalidate();
                self.rdp.rejected.remove(&name);
                self.rdp.one_shot_passwords.remove(&name);
                self.password_forgotten(block, &name, result);
            }
            ConnCmd::SessionOpen { name, key, id } => {
                if block == Some(POPUP_CONN) {
                    self.close_status_popup();
                }
                // A session a block shows: that block comes forward (never the choice of a tab).
                match self.block_showing_session(&id) {
                    Some(b) => self.jump_to_block(b),
                    None => self.open_from_connections(
                        block,
                        OpenWhat::Session { name, key, id },
                        area,
                        m,
                        ppp,
                    ),
                }
            }
            ConnCmd::OpenIn {
                what: OpenWhat::All { targets },
                dest,
            } => {
                self.open_group_in(block, &targets, &dest, area, m, ppp);
                // The new blocks must not appear behind the popup (a failure keeps it open with its notice).
                if block == Some(POPUP_CONN)
                    && self
                        .conn_views
                        .get(&POPUP_CONN)
                        .is_none_or(|v| v.info.as_ref().is_none_or(|(_, err)| !*err))
                {
                    self.close_status_popup();
                }
            }
            ConnCmd::OpenIn { what, dest } => self.open_in_tab(block, &what, &dest),
            ConnCmd::OpenAll { targets } => {
                self.ask_group_tab(block, targets);
            }
            ConnCmd::SaveWsl {
                name,
                tags,
                open_in_tab,
            } => self.save_wsl_options(block, &name, &tags, open_in_tab, ctx),
            ConnCmd::SessionEnd { key, id, .. } => self.end_session_on_target(key, id),
            ConnCmd::Survey { name, key, purpose } => {
                self.begin_survey(block, name, key, purpose);
            }
            ConnCmd::RemoveHelperNow { name, key, mode } => {
                self.run_helper_removal(name, key, mode);
            }
            ConnCmd::EndAllNow { name, key } => self.run_end_all(block, name, key),
            ConnCmd::UpdateHelperNow { name, key, purpose } => {
                self.update_then(block, name, key, purpose);
            }
        }
    }

    /// Deletes the remembered password of SSH host `name`.
    fn forget_password(&mut self, block: Option<BlockId>, name: &str) {
        let result = match self.config.connections.resolve_ssh(name) {
            Ok(h) => {
                let p = remote::host_params(&h, None);
                self.remote
                    .secrets
                    .forget_password(&p.user, &p.hostname, p.port)
            }
            Err(e) => Err(e.text()),
        };
        self.password_forgotten(block, name, result);
    }

    /// The line below the list after "Vergessen" of the remembered password of `name`.
    fn password_forgotten(&mut self, block: Option<BlockId>, name: &str, result: Result<(), Text>) {
        match result {
            Ok(()) => self.set_conn_info(
                block,
                t::conn::info_password_forgotten(Text::data(name.to_owned())),
                false,
            ),
            Err(e) => self.set_conn_info(block, t::conn::info_password_not_forgotten(e), true),
        }
    }

    /// "Neu verbinden": a connection that is up is closed first (its blocks connect again once
    /// it ended); an ended one is connected again by restarting its blocks. Without a block a
    /// new one is opened (it needs a place for the questions).
    pub(crate) fn reconnect(&mut self, target: &Target, area: Rect, m: &Metrics, ppp: f32) {
        let blocks: Vec<BlockId> = match target {
            Target::Ssh { key: Some(k), .. } => self.blocks_on(k),
            Target::Wsl(d) => self.blocks_of_wsl(d),
            Target::Rdp(name) => self.rdp_blocks_of(name),
            _ => Vec::new(),
        };
        if blocks.is_empty() {
            self.open_target_block(target, area, m, ppp);
            return;
        }
        if let Target::Ssh { key: Some(k), .. } = target
            && self.remote.states.get(k).is_some_and(ConnState::is_live)
        {
            self.remote.reconnect_after.insert(k.clone());
            self.remote.disconnect(k);
            return;
        }
        for b in blocks {
            if self.rdp.blocks.contains_key(&b) {
                self.rdp_reconnect(b);
            } else {
                self.restart_block(b, m, ppp, area);
            }
        }
    }

    /// Reads the configuration again after `connections.toml` was written (the file watcher
    /// would do it a moment later).
    fn reload_connections(&mut self, ctx: &egui::Context) {
        match tangram_config::Config::load(&self.config.paths) {
            Ok(c) => {
                self.notices.retain(|n| n.source != NoticeSource::Config);
                self.apply_config(ctx, c);
            }
            Err(issue) => self.notify(NoticeSource::Config, true, issue.text()),
        }
    }

    fn set_conn_info(&mut self, block: Option<BlockId>, text: Text, error: bool) {
        if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
            v.info = Some((text, error));
        }
    }

    fn save_connection(
        &mut self,
        block: Option<BlockId>,
        entry: Box<OwnSsh>,
        original: Option<String>,
        remove: bool,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        let name = entry.name.clone();
        let result = if remove {
            tangram_config::remove_ssh(&paths, &name).map(|_| ())
        } else {
            tangram_config::upsert_ssh(&paths, *entry)
        };
        // A renamed entry: the old name goes.
        let result = result.and_then(|()| match &original {
            Some(o) if !o.eq_ignore_ascii_case(&name) => {
                tangram_config::remove_ssh(&paths, o).map(|_| ())
            }
            _ => Ok(()),
        });
        match result {
            Ok(()) => {
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.form = None;
                }
                let shown = Text::data(name.clone());
                let text = if remove {
                    t::conn::info_no_overrides(shown)
                } else {
                    t::conn::info_saved_ssh(shown)
                };
                self.set_conn_info(block, text, false);
                self.reload_connections(ctx);
            }
            Err(e) => {
                if let Some(f) = block
                    .and_then(|b| self.conn_views.get_mut(&b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(t::conn::err_not_saved(e.text()));
                }
            }
        }
    }

    /// Saves an own RDP entry: `connections.toml` first, then the remembered password and the one for
    /// the next connection attempt (both follow a rename), then the pin to forget. A problem after
    /// the file was written stays in the form, so nothing is lost silently.
    fn save_rdp(
        &mut self,
        block: Option<BlockId>,
        entry: tangram_config::OwnRdp,
        original: Option<String>,
        (password, one_shot): (
            &crate::rdpcred::PasswordChange,
            &crate::rdpcred::OneShotChange,
        ),
        forget_pin: Option<(String, u16)>,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        let name = entry.name.clone();
        let mut result = tangram_config::upsert_rdp(&paths, entry).map_err(|e| e.text());
        // A renamed entry: the old name goes.
        if result.is_ok()
            && let Some(o) = original
                .as_deref()
                .filter(|o| !o.eq_ignore_ascii_case(&name))
        {
            result = tangram_config::remove_rdp(&paths, o)
                .map(|_| ())
                .map_err(|e| e.text());
        }
        let mut late_problem = None;
        if result.is_ok() {
            // An edited entry (new password, secret, user) gets a fresh try.
            self.rdp.rejected.remove(&name);
            self.rdp
                .one_shot_passwords
                .apply(original.as_deref(), &name, one_shot);
            let store = self.remote.secrets.store();
            if let Err(e) = crate::rdpcred::apply_password_change(
                store.as_deref(),
                original.as_deref(),
                &name,
                password,
            ) {
                late_problem = Some(t::conn::err_saved_password_failed(e));
            }
            self.remote.secrets.invalidate();
            if let Some((host, port)) = forget_pin
                && let Err(e) =
                    tangram_rdp::KnownHosts::new(paths.rdp_known_hosts_file()).remove(&host, port)
            {
                // The error of the pin file is English text for logs: shown as data.
                late_problem
                    .get_or_insert(t::conn::err_saved_pin_failed(Text::data(e.to_string())));
            }
        }
        match (result, late_problem) {
            (Ok(()), None) => {
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.form = None;
                }
                self.set_conn_info(block, t::conn::info_saved(Text::data(name)), false);
                self.reload_connections(ctx);
            }
            (Ok(()), Some(problem)) => {
                if let Some(f) = block
                    .and_then(|b| self.conn_views.get_mut(&b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(problem);
                }
                self.reload_connections(ctx);
            }
            (Err(e), _) => {
                if let Some(f) = block
                    .and_then(|b| self.conn_views.get_mut(&b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(t::conn::err_not_saved(e));
                }
            }
        }
    }

    /// Deletes an own RDP entry and its remembered password.
    fn delete_rdp(&mut self, block: Option<BlockId>, name: &str, ctx: &egui::Context) {
        let paths = self.config.paths.clone();
        match tangram_config::remove_rdp(&paths, name) {
            Ok(true) => {
                self.rdp.one_shot_passwords.remove(name);
                let store = self.remote.secrets.store();
                // Without a secret store (non-Windows for now) there is nothing to clean up.
                let secret = match store.as_deref() {
                    Some(s) => crate::rdpcred::forget_password(Some(s), name),
                    None => Ok(()),
                };
                self.remote.secrets.invalidate();
                match secret {
                    Ok(()) => self.set_conn_info(
                        block,
                        t::conn::info_deleted_named(Text::data(name.to_owned())),
                        false,
                    ),
                    Err(e) => self.set_conn_info(
                        block,
                        t::conn::info_deleted_password_left(e, Text::data(name.to_owned())),
                        true,
                    ),
                }
                self.reload_connections(ctx);
            }
            Ok(false) => self.set_conn_info(
                block,
                t::conn::info_not_in_file(Text::data(name.to_owned())),
                true,
            ),
            Err(e) => self.set_conn_info(block, t::conn::err_not_saved(e.text()), true),
        }
    }

    fn remove_connection(
        &mut self,
        block: Option<BlockId>,
        name: &str,
        done: Text,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        match tangram_config::remove_ssh(&paths, name) {
            Ok(true) => {
                self.set_conn_info(
                    block,
                    t::conn::info_named(done, Text::data(name.to_owned())),
                    false,
                );
                self.reload_connections(ctx);
            }
            Ok(false) => self.set_conn_info(
                block,
                t::conn::info_not_in_file(Text::data(name.to_owned())),
                true,
            ),
            Err(e) => self.set_conn_info(block, t::conn::err_not_saved(e.text()), true),
        }
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use tangram_i18n::Lang;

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

    #[test]
    fn open_row_drops_the_duration_then_cuts_the_block_count() {
        let fit = |room| open_row_fit(room, 80.0, 10.0, 70.0);
        // Wide: both stay, as before.
        assert_eq!(
            fit(400.0),
            OpenRowFit {
                duration: true,
                blocks: BlocksFit::Full
            }
        );
        // Tight: the duration goes first.
        assert_eq!(
            fit(120.0),
            OpenRowFit {
                duration: false,
                blocks: BlocksFit::Full
            }
        );
        // Tighter: the block count is shortened, then dropped; never negative room.
        assert_eq!(fit(70.0).blocks, BlocksFit::Cut(60.0));
        assert_eq!(fit(20.0).blocks, BlocksFit::Hidden);
        assert_eq!(fit(-30.0).blocks, BlocksFit::Hidden);
    }

    #[test]
    fn session_row_keeps_the_title_and_drops_chips_first() {
        let all = RowParts {
            run_as: true,
            open: true,
            since: true,
        };
        // Wide row: everything stays (the look does not change).
        assert_eq!(
            session_row_parts(600.0, 80.0, 80.0, Some(50.0), Some(60.0)),
            all
        );
        // Narrow: "als root" goes first, then "offen", then the duration.
        let p = session_row_parts(250.0, 100.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!((p.run_as, p.open, p.since), (false, true, true));
        let p = session_row_parts(200.0, 100.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!((p.run_as, p.open, p.since), (false, false, true));
        let p = session_row_parts(150.0, 100.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!((p.run_as, p.open, p.since), (false, false, false));
        // A long title needs only the minimum, never more.
        let p = session_row_parts(400.0, 900.0, 80.0, Some(50.0), Some(60.0));
        assert_eq!(p, all);
        let p = session_row_parts(300.0, 900.0, 80.0, Some(50.0), Some(60.0));
        assert!(!p.run_as);
    }

    #[test]
    fn ended_blocks_are_not_counted_but_named_in_the_tooltip() {
        let mut row = OpenRow {
            target: Target::Wsl("x".into()),
            title: "web".into(),
            detail: String::new(),
            status: Text::data("Getrennt: Server hat die Verbindung beendet"),
            link: Link::Down,
            live: false,
            blocks: 0,
            ended: 2,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Default::default(),
        };
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "2 getrennt");
        assert!(
            row_tooltip(&row)
                .resolve_in(Lang::De)
                .contains("Getrennte Blöcke (nicht mitgezählt): 2")
        );
        assert!(
            row_tooltip(&row)
                .resolve_in(Lang::De)
                .contains("Server hat die Verbindung beendet")
        );
        row.ended = 0;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "kein Block");
        row.ended = 2;
        row.link = Link::Up;
        row.blocks = 1;
        row.ended = 0;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 Block");
        assert!(!row_tooltip(&row).resolve_in(Lang::De).contains("Getrennte"));
        // Views count with the terminals while the connection is up.
        row.views = 4;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "5 Blöcke");
        assert!(
            row_tooltip(&row)
                .resolve_in(Lang::De)
                .contains("Terminals: 1, Ansichten: 4")
        );
        row.link = Link::Down;
        row.blocks = 0;
        row.ended = 1;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 getrennt");
    }

    /// A restored command waiting for Enter is a block of its connection (not "kein Block" while it
    /// holds the connection); on a connection that is down it is named with the disconnected ones.
    #[test]
    fn a_block_waiting_for_enter_counts_as_a_block() {
        let mut row = OpenRow {
            target: Target::Wsl("x".into()),
            title: "web".into(),
            detail: String::new(),
            status: t::conn::row_connected(),
            link: Link::Up,
            live: true,
            blocks: 0,
            ended: 0,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Default::default(),
        };
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "kein Block");
        count_waiting(&mut row, 1);
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 Block");
        count_waiting(&mut row, 0);
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "1 Block");
        row.views = 1;
        assert_eq!(blocks_text(&row).resolve_in(Lang::De), "2 Blöcke");
        let mut down = OpenRow {
            link: Link::Down,
            blocks: 0,
            views: 0,
            ..row
        };
        count_waiting(&mut down, 2);
        assert_eq!(blocks_text(&down).resolve_in(Lang::De), "2 getrennt");
    }

    /// Background work that keeps a connection without blocks is named instead of "kein Block".
    #[test]
    fn background_work_is_named_while_no_block_uses_the_connection() {
        let mut row = OpenRow {
            target: Target::Wsl("x".into()),
            title: "web".into(),
            detail: String::new(),
            status: t::conn::row_connected(),
            link: Link::Up,
            live: true,
            blocks: 0,
            ended: 0,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: crate::connview::Background {
                transfers: 1,
                installing: true,
                cancelled: false,
            },
        };
        let text = |r: &OpenRow| {
            let t = blocks_text(r);
            (t.resolve_in(Lang::De), t.resolve_in(Lang::En))
        };
        assert_eq!(
            text(&row),
            (
                "kein Block · Übertragung läuft".into(),
                "no block · transfer running".into()
            )
        );
        row.background.transfers = 3;
        assert_eq!(text(&row).0, "kein Block · 3 Übertragungen laufen");
        row.background.transfers = 0;
        assert_eq!(
            text(&row),
            (
                "kein Block · Helfer wird installiert".into(),
                "no block · installing the helper".into()
            )
        );
        // A block uses it: blocks as usual.
        row.views = 1;
        assert_eq!(text(&row).0, "1 Block");
    }

    /// Space reaches the form and the question, in the list it stays text; function
    /// keys and Ctrl/Alt combos go to the shortcuts.
    #[test]
    fn space_reaches_the_form_and_function_keys_the_shortcuts() {
        let none = egui::Modifiers::NONE;
        assert!(conn_handles_key(egui::Key::Space, none, true));
        assert!(!conn_handles_key(egui::Key::Space, none, false));
        assert!(conn_handles_key(egui::Key::Enter, none, false));
        assert!(!conn_handles_key(
            egui::Key::Enter,
            egui::Modifiers::ALT,
            false
        ));
        assert!(!conn_handles_key(egui::Key::A, none, true));
        assert!(!conn_handles_key(egui::Key::F7, none, true));
        // The tab "Geheimnisse" takes only the arrows without modifiers.
        assert!(secrets_tab_key(egui::Key::ArrowLeft, none));
        assert!(!secrets_tab_key(egui::Key::Enter, none));
        assert!(!secrets_tab_key(egui::Key::Tab, none));
        assert!(!secrets_tab_key(
            egui::Key::ArrowLeft,
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT
        ));
        // Ctrl+Shift+Arrow stays block navigation; plain arrows switch the tabs.
        let cs = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        for k in [
            egui::Key::ArrowLeft,
            egui::Key::ArrowRight,
            egui::Key::ArrowUp,
            egui::Key::ArrowDown,
        ] {
            assert!(!conn_handles_key(k, cs, false));
            assert!(!conn_handles_key(k, cs, true));
            assert!(crate::keys::view_passes_to_shortcuts(k, cs));
            assert!(conn_handles_key(k, none, false));
        }
        assert!(crate::keys::view_passes_to_shortcuts(egui::Key::F7, none));
        // Space on a choice field switches it (it was unreachable before).
        let mut f = crate::connview::EditForm::new_entry();
        let values = |f: &crate::connview::EditForm| -> Vec<String> {
            f.fields.iter().map(|x| x.value.clone()).collect()
        };
        let before = values(&f);
        let choice = (0..f.fields.len()).find(|&i| {
            f.cursor = i;
            f.key(egui::Key::Space, none);
            values(&f) != before
        });
        assert!(choice.is_some(), "a choice field changes with Space");
    }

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

    #[test]
    fn buttons_wrap_into_rows() {
        let (slots, rows) = wrap_slots(&[100.0, 100.0, 100.0], 500.0, 8.0);
        assert_eq!(rows, 1);
        assert_eq!(slots, vec![(0.0, 0), (108.0, 0), (216.0, 0)]);
        let (slots, rows) = wrap_slots(&[100.0, 100.0, 100.0], 250.0, 8.0);
        assert_eq!(rows, 2);
        assert_eq!(slots, vec![(0.0, 0), (108.0, 0), (0.0, 1)]);
        // A button wider than the row: a row of its own, never an empty row first.
        let (slots, rows) = wrap_slots(&[300.0, 50.0], 200.0, 8.0);
        assert_eq!(rows, 2);
        assert_eq!(slots, vec![(0.0, 0), (0.0, 1)]);
        assert_eq!(wrap_slots(&[], 200.0, 8.0), (vec![], 1));
    }
}

#[cfg(test)]
mod tab_tests {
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
