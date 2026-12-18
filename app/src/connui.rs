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
use crate::view::zscale::sc;

mod import_ui;
mod multi_ui;
mod team_ui;
pub(crate) mod team_write;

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
/// Secondary text on the tinted selected row.
const ON_SELECTION: Tok = Tok(AppColor::TextOnSelection);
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
/// Height of the heading of a group of the form.
const FORM_GROUP_H: f32 = 26.0;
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
    button_ex(
        ui,
        p,
        rect,
        id,
        label,
        (enabled, danger, false),
        keyboard,
        sense_click,
    )
}

/// A button like [`button`]; `style` = (enabled, danger, primary). The primary one (the default button of a
/// form) is filled with the accent colour.
#[allow(clippy::too_many_arguments)]
fn button_ex(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: Id,
    label: &Text,
    style: (bool, bool, bool),
    keyboard: bool,
    sense_click: bool,
) -> bool {
    let (enabled, danger, primary) = style;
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
    let hovered = resp.hovered() && enabled && sense_click;
    let accent = style::accent();
    let fill = if danger && enabled {
        DANGER_BG.c()
    } else if primary && enabled {
        if hovered {
            style::mix(accent, Color32::WHITE, 0.18)
        } else {
            accent
        }
    } else if hovered {
        BTN_HOVER.c()
    } else {
        BTN_BG.c()
    };
    p.rect_filled(rect, style::round(style::RADIUS_SM), fill);
    if keyboard {
        p.rect_stroke(
            rect,
            style::round(style::RADIUS_SM),
            Stroke::new(1.5, if primary { HEADER_TEXT.c() } else { ACCENT.c() }),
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
        if !enabled {
            MUTED.c()
        } else if primary && !danger {
            style::text_on(fill)
        } else {
            HEADER_TEXT.c()
        },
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
        ) || (modal && key == K::Space)
            // The selection of several connections: Ctrl+Space switches one, Ctrl+A chooses all shown.
            || (mods.ctrl && !mods.shift && (key == K::Space || (!modal && key == K::A))))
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

/// Which form of a connections view is open (for the keys of its fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// None: the search field of "Verwalten".
    None,
    /// The form of one connection.
    One,
    /// The form of several connections.
    Multi,
}

/// Keys for a connections view whose text field or drop-down has the keyboard: egui
/// edits the text and works the drop-down itself; the view only gets the keys that move
/// between fields or end the form (and, from the search field, move in the list). Returns
/// whether the key goes to the view. `form`: the edit form is open; `popup`: an egui list or
/// menu is open (Enter and Esc are for it).
fn field_key_to_view(key: egui::Key, mods: egui::Modifiers, form: Form, popup: bool) -> bool {
    use egui::Key as K;
    if popup || mods.alt {
        return false;
    }
    if mods.ctrl {
        // The selection of several connections: Ctrl+Space switches (in the form of several connections: "für
        // alle überschreiben" of the field), Ctrl+A chooses all shown, Ctrl+Arrow moves only the keyboard position.
        return !mods.shift
            && match form {
                Form::None => matches!(
                    key,
                    K::Space | K::A | K::ArrowUp | K::ArrowDown | K::PageUp | K::PageDown
                ),
                Form::Multi => key == K::Space,
                Form::One => false,
            };
    }
    let form = form != Form::None;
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
    // "Importieren …": PuTTY and SuperPuTTY are looked for; with one of them there the choice where from, else
    // at once the file dialog; its answer becomes the preview.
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
        return out;
    }
    let modal = view.is_modal();
    view.clamp(cx);

    // Section tabs.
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
        let w = text_width(&p, &hint.resolve(), 11.5);
        if inner.max.x - w >= x + sc(12.0) {
            p.text_t(
                pos2(inner.max.x, inner.min.y + sc(TAB_H) / 2.0),
                Align2::RIGHT_CENTER,
                hint,
                font(11.5),
                DIM_TEXT.c(),
            );
            break;
        }
    }

    // Search field ("Verwalten").
    let mut top = inner.min.y + sc(TAB_H) + sc(6.0);
    if view.section == Section::Manage {
        // The switch "Nach Tags gruppiert / Flache Liste" right of the search field, as far as it fits.
        let flat = view.flat(cx);
        let switch = view_switch_layout(&p, inner.width());
        let switch_w = switch.as_ref().map_or(0.0, |s| s.width + sc(6.0));
        if let Some(sw) = &switch {
            let sr = Rect::from_min_size(
                pos2(inner.max.x - sw.width, top),
                vec2(sw.width, sc(SEARCH_H)),
            );
            if let Some(to_flat) = paint_view_switch(ui, &p, sr, id, sw, flat, modal)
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
        if has && view.section == Section::Manage && view.form.is_none() {
            // Ctrl+A chose all shown connections (`conn_key`); the field must not also mark its text, or the
            // next letter would replace the search and the selection with it.
            wui.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(e, egui::Event::Key { key: egui::Key::A, modifiers, .. } if modifiers.command_only())
                })
            });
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

/// The labels of the switch of the list view and its width.
struct ViewSwitch {
    grouped: Text,
    flat: Text,
    widths: [f32; 2],
    width: f32,
}

/// The switch fits right of a search field of at least this width (points before scaling).
const SEARCH_MIN_W: f32 = 110.0;

/// The labels of the switch that fit in `avail`: the full ones, else the short ones, else none (the search field
/// keeps its room).
fn view_switch_layout(p: &egui::Painter, avail: f32) -> Option<ViewSwitch> {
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
fn paint_view_switch(
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    id: BlockId,
    sw: &ViewSwitch,
    flat: bool,
    modal: bool,
) -> Option<bool> {
    let round = style::round(style::RADIUS_SM);
    p.rect_filled(r, round, BTN_BG.c());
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
            p.rect_filled(seg, round, SELECTED_BG.c());
        } else if resp.hovered() && !modal {
            p.rect_filled(seg, round, HOVER_BG.c());
        }
        p.text_t(
            seg.center(),
            Align2::CENTER_CENTER,
            label.clone(),
            font(12.5),
            if on { HEADER_TEXT.c() } else { DIM_TEXT.c() },
        );
        if resp.clicked() && !on {
            chosen = Some(k == 1);
        }
        resp.on_hover_t(tip);
    }
    chosen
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
        // A disabled button says why.
        if let Some(tip) = b.tip.clone().filter(|_| !b.enabled && !modal) {
            ui.interact(r, Id::unique(("conn-btn-tip", id, i)), Sense::hover())
                .on_hover_t(tip);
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
        // In "Verwalten" every chosen connection is marked; with several the keyboard position has a frame.
        let chosen = match section {
            Section::Manage => view.row_picked(&mrows, idx, cx),
            Section::Open | Section::Secrets => idx == sel,
        };
        if chosen {
            lp.rect_filled(r, style::round(style::RADIUS_SM), SELECTED_BG);
        } else if resp.hovered() && !modal {
            lp.rect_filled(r, style::round(style::RADIUS_SM), HOVER_BG);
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
        // The command chosen in the context menu of the row (it acts on the selected row).
        let mut menu_act: Option<BtnAct> = None;
        match section {
            Section::Open => match items.get(idx).copied() {
                Some(OpenItem::Conn(c)) => {
                    if let Some(row) = cx.open.get(c) {
                        let folded = row_key(row).is_some_and(|k| view.folded.contains(k));
                        let (tick, cut) = paint_open_row(&lp, r, row, now, folded, idx == sel);
                        want_tick |= tick;
                        menu_act = connection_menu(&resp, row, out);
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
                        if let Some(tip) = paint_session_row(&lp, r, sess, idx == sel) {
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
                        let check = view.is_multi().then_some(chosen);
                        let tip =
                            paint_manage_row(ui, &lp, r, item, *depth, id, idx, (chosen, check));
                        menu_act = if view.is_multi() && chosen {
                            multi_ui::multi_menu(&resp, &view.buttons(cx))
                        } else {
                            manage_menu(&resp, item, cx.connections, out)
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
                    }
                }
                Some(MRow::Tag {
                    name,
                    count,
                    folded,
                    file,
                    depth,
                }) => {
                    let picked_in = if *folded {
                        view.tag_picked(name, file.as_deref(), cx)
                    } else {
                        0
                    };
                    let tr = Rect::from_min_max(
                        r.min + vec2(sc(GROUP_INDENT) * *depth as f32, 0.0),
                        r.max,
                    );
                    paint_tag_row(&lp, tr, name, (*count, picked_in), *folded, chosen);
                    if double && !group_folded_now {
                        view.toggle_tag(name, file.as_deref());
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
                Some(MRow::File {
                    id: f,
                    count,
                    folded,
                }) => {
                    let heads = view.heads(cx);
                    if let Some(head) = heads.iter().find(|h| h.id == *f) {
                        let picked_in = if *folded { view.file_picked(f, cx) } else { 0 };
                        paint_file_row(&lp, r, head, (*count, picked_in), *folded, chosen);
                        resp.clone().on_hover_t(file_tip(head));
                    }
                    let mut act = None;
                    resp.context_menu(|ui| {
                        let fold = if *folded {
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
                        view.manage_sel = idx;
                        if let Some(c) = view.activate(a, cx) {
                            out.cmds.push(c);
                        }
                    }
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

/// A scroll bar thumb at the right edge of `list` when not everything fits (`n` rows, `visible` of them
/// shown, starting at `first`). Shared by the lists and the import preview.
pub(super) fn paint_scroll_thumb(
    p: &egui::Painter,
    list: Rect,
    n: usize,
    visible: usize,
    first: usize,
) {
    if n > visible {
        let track = Rect::from_min_max(pos2(list.max.x - sc(4.0), list.min.y), list.max);
        let th = (track.height() * visible as f32 / n as f32).max(16.0);
        let ty = track.min.y + (track.height() - th) * first as f32 / (n - visible) as f32;
        p.rect_filled(
            Rect::from_min_size(pos2(track.min.x, ty), vec2(sc(4.0), th)),
            2.0,
            Tok(AppColor::Scrollbar).c(),
        );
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
    sel: bool,
) -> (bool, bool) {
    let cy = r.center().y;
    // On the tinted selected row the secondary colours are lightened so that it stays readable.
    let dim_text = if sel { ON_SELECTION.c() } else { DIM_TEXT.c() };
    let muted = if sel { ON_SELECTION.c() } else { MUTED.c() };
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
        p.add(egui::Shape::convex_polygon(pts, dim_text, Stroke::NONE));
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
            let g = p.layout_no_wrap_data(d, font(12.5), dim_text);
            // Fixed width column so that the other columns do not jump while the time counts.
            p.galley(pos2(right - g.size().x, cy - g.size().y / 2.0), g, dim_text);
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
        let bg = p.layout_no_wrap_data(&blocks_shown, font(12.5), dim_text);
        let col_w = bg.size().x.max(if fit.blocks == BlocksFit::Full {
            60.0
        } else {
            0.0
        });
        p.galley(
            pos2(right - bg.size().x, cy - bg.size().y / 2.0),
            bg,
            dim_text,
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
        muted,
    );
    (ticking, cut)
}

/// Width of the fold triangle's column in the "Offen" rows.
const FOLD_W: f32 = 20.0;

/// The SSH part of the context menu of a connection: "Dauerhafte Sitzungen anzeigen", "Alle dauerhaften Sitzungen
/// beenden …", "Helfer entfernen …" (`sessmanage.rs`).
struct SshMenu<'a> {
    name: &'a str,
    key: Option<&'a ConnectionKey>,
    /// `Some(false)` when the helper is known not to be there (then it cannot be removed).
    installed: Option<bool>,
}

/// The context menu of a connection (a row of "Offen" or an entry of "Verwalten"): first the commands that act
/// on the row (`acts`: the same as the buttons), below the SSH commands. Returns the chosen command of `acts`;
/// the SSH commands go to `out` themselves.
fn row_menu(
    resp: &egui::Response,
    acts: &[(BtnAct, bool)],
    ssh: Option<SshMenu>,
    out: &mut Painted,
) -> Option<BtnAct> {
    let mut chosen = None;
    resp.context_menu(|ui| {
        for &(act, enabled) in acts {
            if let Some(label) = act.menu_label()
                && ui
                    .add_enabled(enabled, tangram_i18n_egui::button(label))
                    .clicked()
            {
                chosen = Some(act);
                ui.close();
            }
        }
        let Some(ssh) = ssh else {
            return;
        };
        if !acts.is_empty() {
            ui.separator();
        }
        let survey = |purpose| ConnCmd::Survey {
            name: ssh.name.to_owned(),
            key: ssh.key.cloned(),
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
        let can_remove = ssh.installed != Some(false);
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
    chosen
}

/// The context menu of a row of "Offen": open, reconnect, disconnect, and for an SSH connection its sessions and
/// helper.
fn connection_menu(resp: &egui::Response, row: &OpenRow, out: &mut Painted) -> Option<BtnAct> {
    let can_end = row.live && matches!(row.target, Target::Ssh { .. } | Target::Rdp(_));
    let acts = [
        (BtnAct::OpenBlock, true),
        (BtnAct::Reconnect, true),
        (BtnAct::Disconnect, can_end),
    ];
    let ssh = match &row.target {
        Target::Ssh { name, key } => Some(SshMenu {
            name,
            key: key.as_ref(),
            installed: row.helper,
        }),
        _ => None,
    };
    row_menu(resp, &acts, ssh, out)
}

/// The context menu of an entry of "Verwalten".
fn manage_menu(
    resp: &egui::Response,
    item: &ManageItem,
    connections: &tangram_config::Connections,
    out: &mut Painted,
) -> Option<BtnAct> {
    let acts: Vec<(BtnAct, bool)> = item
        .menu_acts_in(connections)
        .into_iter()
        .map(|a| (a, true))
        .collect();
    let ssh = match item.target() {
        Some(Target::Ssh { name, key }) => Some((name, key)),
        _ => None,
    };
    row_menu(
        resp,
        &acts,
        ssh.as_ref().map(|(name, key)| SshMenu {
            name,
            key: key.as_ref(),
            installed: None,
        }),
        out,
    )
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
fn paint_session_row(
    p: &egui::Painter,
    r: Rect,
    s: &crate::connview::SessionRow,
    sel: bool,
) -> Option<Text> {
    // On the tinted selected row the secondary colours are lightened so that it stays readable.
    let dim_text = if sel { ON_SELECTION.c() } else { DIM_TEXT.c() };
    let muted = if sel { ON_SELECTION.c() } else { MUTED.c() };
    let cy = r.center().y;
    let x0 = r.min.x + sc(FOLD_W) + sc(8.0);
    let line = Stroke::new(1.0, LINE);
    p.line_segment([pos2(x0, r.min.y), pos2(x0, cy)], line);
    p.line_segment([pos2(x0, cy), pos2(x0 + sc(9.0), cy)], line);
    let title_x = x0 + sc(14.0);
    let g = p.layout_no_wrap_t(s.since.clone(), font(12.5), dim_text);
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
            dim_text,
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
    let color = if s.ended { muted } else { HEADER_TEXT.c() };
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

/// A tag section row: the fold triangle, the name of the tag and the number of connections in it (`counts`: in
/// it, and how many of them are chosen while it is folded).
fn paint_tag_row(
    p: &egui::Painter,
    r: Rect,
    name: &str,
    (count, picked): (usize, usize),
    folded: bool,
    sel: bool,
) {
    let muted = if sel { ON_SELECTION.c() } else { MUTED.c() };
    let cy = r.center().y;
    let x0 = r.min.x;
    paint_fold_triangle(p, r, folded, sel);
    let title = p.layout_no_wrap_data(name, font(14.0), HEADER_TEXT.c());
    let tx = x0 + sc(FOLD_W) + sc(10.0);
    let tw = title.size().x;
    p.galley(pos2(tx, cy - title.size().y / 2.0), title, HEADER_TEXT.c());
    let n = p.text_t(
        pos2(tx + tw + sc(8.0), cy),
        Align2::LEFT_CENTER,
        Text::data(count.to_string()),
        font(12.0),
        muted,
    );
    if picked > 0 {
        // The chosen connections stay chosen while the section is folded: say how many.
        style::paint_chip(
            p,
            n.max.x + sc(8.0),
            cy,
            &t::connmulti::tag_selected(picked),
            Tone::Info,
        );
    }
}

/// The fold triangle at the left of a section head row (pointing right while folded).
fn paint_fold_triangle(p: &egui::Painter, r: Rect, folded: bool, sel: bool) {
    let dim_text = if sel { ON_SELECTION.c() } else { DIM_TEXT.c() };
    let c = pos2(r.min.x + sc(FOLD_W) / 2.0 + sc(4.0), r.center().y);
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
    p.add(egui::Shape::convex_polygon(pts, dim_text, Stroke::NONE));
}

/// The tooltip of the head of the block of a linked file: its name, path and problem, whether the file may be
/// changed from here, what was left out of it, and how it folds.
pub(crate) fn file_tip(head: &crate::connview::FileHead) -> Text {
    let mut tip = head.tip.clone();
    let mut add = |line: Text| {
        tip = Some(match tip.take() {
            Some(t) => t::dir::join_lines(t, line),
            None => line,
        });
    };
    add(access_tip(head.extra.access));
    if !head.extra.notes.is_empty() {
        add(t::linked::tip_skipped());
        for n in &head.extra.notes {
            add(n.clone());
        }
    }
    add(t::linked::tip_fold());
    tip.unwrap_or_else(t::linked::tip_fold)
}

/// What the access chip of a block head says in its tooltip.
fn access_tip(access: crate::connview::FileAccess) -> Text {
    use crate::connview::FileAccess as A;
    match access {
        A::ReadOnly => t::linked::tip_access_read_only(),
        A::Changeable => t::linked::tip_access_changeable(),
        A::Protected => t::linked::tip_access_protected(),
    }
}

/// The chip of a block head that tells whether the file may be changed from here.
fn access_chip(access: crate::connview::FileAccess) -> (Text, Tone) {
    use crate::connview::FileAccess as A;
    match access {
        A::ReadOnly => (t::linked::chip_read_only(), Tone::Neutral),
        A::Changeable => (t::linked::chip_changeable(), Tone::Info),
        A::Protected => (t::linked::chip_protected(), Tone::Warn),
    }
}

/// The head row of the block of a linked file: fold triangle, name, number of connections (`picked` of them chosen
/// while folded), its state if it is not current, the number of entries left out, whether the file may be changed
/// from here (right) and, for an empty block with a problem, why.
pub(crate) fn paint_file_row(
    p: &egui::Painter,
    r: Rect,
    head: &crate::connview::FileHead,
    (count, picked): (usize, usize),
    folded: bool,
    sel: bool,
) {
    let muted = if sel { ON_SELECTION.c() } else { MUTED.c() };
    // A line above the head separates the blocks.
    p.hline(r.x_range(), r.min.y + 0.5, Stroke::new(1.0, LINE.c()));
    paint_fold_triangle(p, r, folded, sel);
    let cy = r.center().y;
    let tx = r.min.x + sc(FOLD_W) + sc(10.0);
    // The access chip stands at the right edge, so it is always in the same place.
    let (access_text, access_tone) = access_chip(head.extra.access);
    let access = style::paint_chip_right(p, r.max.x - sc(10.0), cy, &access_text, access_tone);
    let limit = access.min.x - sc(8.0);
    let title = p.layout_no_wrap_data(&head.name, font(14.0), HEADER_TEXT.c());
    let tw = title.size().x;
    p.galley(pos2(tx, cy - title.size().y / 2.0), title, HEADER_TEXT.c());
    // Only the number, as in the heads of the tag sections.
    let n = p.text_t(
        pos2(tx + tw + sc(8.0), cy),
        Align2::LEFT_CENTER,
        Text::data(count.to_string()),
        font(12.0),
        muted,
    );
    let mut x = n.max.x + sc(8.0);
    let chip = |text: &Text, tone: Tone, x: f32| {
        let w = style::chip_width(p, text);
        (x + w <= limit).then(|| style::paint_chip(p, x, cy, text, tone).max.x + sc(8.0))
    };
    if let Some(state) = &head.state {
        let tone = if head.problem {
            Tone::Warn
        } else {
            Tone::Neutral
        };
        x = chip(state, tone, x).unwrap_or(x);
    }
    if head.extra.skipped > 0 {
        x = chip(&t::linked::chip_skipped(head.extra.skipped), Tone::Warn, x).unwrap_or(x);
    }
    if picked > 0 {
        x = chip(&t::connmulti::tag_selected(picked), Tone::Info, x).unwrap_or(x);
    }
    // An empty block with a problem says why (the whole text is in the tooltip).
    if let Some(reason) = &head.extra.reason
        && limit - x >= sc(60.0)
    {
        let clip = Rect::from_min_max(pos2(x, r.min.y), pos2(limit, r.max.y));
        p.with_clip_rect(clip).text_t(
            pos2(x, cy),
            Align2::LEFT_CENTER,
            reason.clone(),
            font(12.0),
            muted,
        );
    }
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

/// How the name and the source chip share a row of "Verwalten": the room for the name and whether the chip is
/// drawn. `left`/`right`: the free span of the row; the name keeps its whole width, or at least `min_name`, and
/// the chip only appears where it leaves that much room (a chip never covers the name).
fn name_and_chip(name_w: f32, chip_w: f32, left: f32, right: f32, min_name: f32) -> (f32, bool) {
    let gap = sc(8.0);
    let with_chip = right - chip_w - gap - left;
    if with_chip >= name_w.min(min_name) {
        (with_chip.min(name_w.max(0.0)).max(0.0), true)
    } else {
        ((right - left).max(0.0), false)
    }
}

/// Where the name of a row of "Verwalten" at `depth` starts.
pub(super) fn manage_row_left(r: Rect, depth: usize) -> f32 {
    r.min.x
        + sc(10.0)
        + if depth > 0 {
            sc(GROUP_INDENT) * depth as f32 + sc(FOLD_W) - sc(10.0)
        } else {
            0.0
        }
}

/// A row of "Verwalten": name, detail, tags and the source chip; `(sel, check)`: the row is chosen, and with
/// several chosen its check box (before the name). Returns the response of the chip (for its tooltip) when it is
/// drawn.
#[allow(clippy::too_many_arguments)]
fn paint_manage_row(
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    item: &ManageItem,
    depth: usize,
    id: BlockId,
    idx: usize,
    (sel, check): (bool, Option<bool>),
) -> Option<egui::Response> {
    // On the tinted selected row the secondary colours are lightened so that it stays readable.
    let muted = if sel { ON_SELECTION.c() } else { MUTED.c() };
    let cy = r.center().y;
    let mut left = manage_row_left(r, depth);
    if let Some(on) = check {
        left += multi_ui::paint_row_check(p, r, depth, on);
    }
    let right = r.max.x - sc(10.0);
    let chip_text = crate::connview::entry_chip(&item.entry);
    let chip_w = style::chip_width(p, &chip_text);
    let full = p.layout_no_wrap_data(&item.entry.name, font(14.0), HEADER_TEXT.c());
    let (name_room, show_chip) = name_and_chip(full.size().x, chip_w, left, right, sc(100.0));
    // A name that does not fit ends with an ellipsis (the chip stays clear of it).
    let title = if full.size().x <= name_room {
        full
    } else {
        let cut = crate::view::status::ellipsize(&item.entry.name, name_room, &|t| {
            text_width(p, t, 14.0)
        });
        p.layout_no_wrap_data(&cut, font(14.0), HEADER_TEXT.c())
    };
    let tw = title.size().x;
    p.galley(
        pos2(left, cy - title.size().y / 2.0),
        title,
        HEADER_TEXT.c(),
    );
    let mut chip_hit = None;
    let mut tags_right = right;
    if show_chip {
        let chip = style::paint_chip_right(p, right, cy, &chip_text, Tone::Source);
        chip_hit = Some(ui.interact(chip, Id::unique(("conn-chip", id, idx)), Sense::hover()));
        tags_right = chip.min.x - sc(6.0);
    }
    // The tags as chips left of it.
    let tags_left = paint_tag_chips(p, tags_right, cy, &item.entry.tags, left + tw + sc(12.0));
    let detail_x = (left + tw + sc(12.0)).max(r.min.x + r.width() * 0.30);
    let clip = Rect::from_min_max(pos2(detail_x, r.min.y), pos2(tags_left - sc(8.0), r.max.y));
    // A sliver of the detail is no information: it is left out below a few letters' width.
    if clip.width() >= sc(48.0) {
        p.with_clip_rect(clip.intersect(r)).text_t(
            pos2(detail_x, cy),
            Align2::LEFT_CENTER,
            item.detail.clone(),
            font(12.5),
            muted,
        );
    }
    chip_hit
}

/// The tooltip of the source chip.
fn chip_tip(
    entry: &tangram_config::ConnectionEntry,
    connections: &tangram_config::Connections,
) -> Text {
    use tangram_config::ConnectionSource as S;
    // "Allow changes" is on, but the file is write-protected: it is only read, and the tooltip says why.
    if let Some(f) = entry.file.as_ref().filter(|f| {
        entry.source == S::Linked
            && crate::connview::team_file::file_write_protected(connections, &f.id)
    }) {
        return t::teamwrite::tip_chip_protected(Text::data(f.name.clone()));
    }
    // A file that may be changed: the tooltip does not say it is only read.
    if let Some(f) = entry.file.as_ref().filter(|f| {
        entry.source == S::Linked && crate::connview::team_file::file_writable(connections, &f.id)
    }) {
        return t::teamwrite::tip_chip(Text::data(f.name.clone()));
    }
    match entry.source {
        S::SshConfig => t::conn::tip_chip_ssh_config(),
        S::Own => t::conn::tip_chip_own(),
        S::SshConfigWithOverrides => t::conn::tip_chip_ssh_config_own(),
        S::Wsl => t::conn::tip_chip_wsl(),
        S::Local => t::conn::tip_chip_local(),
        S::Putty => t::putty::tip_chip_putty(),
        S::SuperPutty => t::putty::tip_chip_superputty(),
        S::Linked => t::linked::tip_chip(Text::data(
            entry
                .file
                .as_ref()
                .map(|f| f.name.clone())
                .unwrap_or_default(),
        )),
    }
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
    form.sync_multi();
    form.sync_file(cx.connections);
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
    let g = p.layout_t(hint, font(12.0), DIM_TEXT.c(), width);
    let gh = g.size().y;
    p.galley(pos2(left, y), g, DIM_TEXT.c());
    y += gh + sc(8.0);
    // Form of several connections: the heading of the column with the boxes.
    if form.multi.is_some() {
        p.text_t(
            pos2(left + sc(FORM_LABEL_W), y + sc(8.0)),
            Align2::LEFT_CENTER,
            t::connmulti::head_override(),
            font(11.5),
            DIM_TEXT.c(),
        );
        y += sc(18.0);
    }

    // Buttons at the bottom, the error line above them.
    let btn_y = inner.max.y - sc(BTN_H);
    // The line above the buttons wraps (a message about a colleague's change is long), at most a few lines.
    let busy = form.file.as_ref().is_some_and(|f| f.busy);
    let err_galley = form.error.clone().map(|e| {
        let color = if busy { DIM_TEXT.c() } else { ERROR_TEXT.c() };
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
            DIM_TEXT.c(),
            (width - sc(FORM_LABEL_W) - sc(12.0)).max(sc(120.0)),
        )
    });
    let name_note_h = name_note.as_ref().map_or(0.0, |g| g.size().y + sc(4.0));
    // The copy form says what the rows below the options are.
    let preview_heading = form
        .file
        .as_deref()
        .is_some_and(|f| matches!(f.what, crate::connview::team_file::FileWhat::Copy { .. }));
    let mut preview_seen = false;
    // Row heights (a field with an error is taller); scroll so the focused row is visible.
    form.poll_key_pick();
    // Space above a row: the heading of its group, or a gap before "Erweitert"; hidden rows have no height.
    let n_fields = form.fields.len();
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
                    HEADER_TEXT.c(),
                );
                let ry = cy + sc(11.0);
                rp.hline(left..=left + width, ry, Stroke::new(1.0, LINE.c()));
            }
            let r = Rect::from_min_size(pos2(field_x, fy), vec2(field_w, sc(FORM_ROW_H) - sc(4.0)));
            let visible = r.max.y > rp.clip_rect().min.y && r.min.y < rp.clip_rect().max.y;
            if f.id == crate::connview::FieldId::Advanced {
                // The row that folds the rarely needed fields in and out.
                let row = Rect::from_min_size(
                    pos2(left, fy),
                    vec2(
                        width.min(sc(FORM_LABEL_W) + sc(160.0)),
                        sc(FORM_ROW_H) - sc(4.0),
                    ),
                );
                let hit = wui.interact(row, Id::unique(("conn-advanced", id)), Sense::CLICK);
                if visible {
                    if hit.hovered() {
                        rp.rect_filled(row, style::round(style::RADIUS_SM), HOVER_BG.c());
                    }
                    if cursor == i && active {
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
                        DIM_TEXT.c(),
                    );
                    rp.text_t(
                        pos2(row.min.x + sc(26.0), row.center().y),
                        Align2::LEFT_CENTER,
                        f.label.clone(),
                        font(13.5),
                        HEADER_TEXT.c(),
                    );
                }
                if hit.clicked() {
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
                    DIM_TEXT.c(),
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
                    if button(
                        wui,
                        &rp,
                        b,
                        Id::unique(("conn-key-browse", id)),
                        browse_label.as_ref().unwrap_or(&t::conn::btn_choose_key()),
                        true,
                        false,
                        false,
                        true,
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
                        Stroke::new(1.5, ERROR_TEXT),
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
                if f.id == crate::connview::FieldId::Tags && !suggestions.is_empty() {
                    let cy = fy + sc(FORM_ROW_H) + sc(FORM_SUGGEST_H) / 2.0 - sc(4.0);
                    let mut x = field_x;
                    let mut picked = None;
                    // Room for the count of the tags left out ("+3"), if there are more than fit.
                    let more_w = text_width(&rp, "+99", 12.0) + sc(6.0);
                    let mut shown_n = 0;
                    for (k, g) in suggestions.iter().enumerate() {
                        let text = Text::data(g.clone());
                        let w = style::chip_width(&rp, &text);
                        let reserve = if k + 1 < suggestions.len() {
                            more_w
                        } else {
                            0.0
                        };
                        if x + w + reserve > field_x + field_w {
                            break;
                        }
                        shown_n += 1;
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
                    if shown_n < suggestions.len() {
                        rp.text_t(
                            pos2(x, cy),
                            Align2::LEFT_CENTER,
                            Text::data(format!("+{}", suggestions.len() - shown_n)),
                            font(12.0),
                            DIM_TEXT.c(),
                        );
                    }
                    if let Some(g) = picked {
                        f.value = tangram_config::complete_tag(&f.value, &g);
                        f.error = None;
                        touched.push(i);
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
                if f.id == crate::connview::FieldId::Name
                    && let Some(g) = &name_note
                {
                    let dy = if f.error.is_some() { 16.0 } else { 0.0 };
                    rp.galley(
                        pos2(field_x, fy + sc(FORM_ROW_H) - sc(2.0) + dy),
                        g.clone(),
                        DIM_TEXT.c(),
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
        _ if active && on_name && !moved => inputs::Want::Keep,
        Some(w) if active && focus_field.is_none() => inputs::Want::Field(w),
        _ if focus_field.is_some() => inputs::Want::Keep,
        _ => inputs::Want::Nothing,
    };
    inputs::sync_focus(ui.ctx(), Id::unique(("conn-form", id)), &ids, want);
    if let Some(g) = err_galley {
        // While a connection file is written the line says so (not an error).
        let color = if busy { DIM_TEXT.c() } else { ERROR_TEXT.c() };
        p.with_clip_rect(Rect::from_min_size(
            pos2(left, rows_bottom + sc(2.0)),
            vec2(inner.width(), err_h),
        ))
        .galley(pos2(left, rows_bottom + sc(4.0)), g, color);
    }
    // Buttons.
    let save_pos = form.save_position();
    let mut outcome = None;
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
        if button_ex(
            ui,
            p,
            r,
            Id::unique(("conn-form-btn", id, j)),
            &label,
            (true, false, j == 0),
            keyboard,
            true,
        ) {
            match j {
                0 => outcome = Some(FormOutcome::Save),
                1 => outcome = Some(FormOutcome::Cancel),
                _ => reset = true,
            }
        }
    }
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
        let ctx = ui.ctx().clone();
        let ask =
            if form.file.as_deref().is_some_and(|f| {
                matches!(f.what, crate::connview::team_file::FileWhat::Copy { .. })
            }) {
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
        let dim = if k == panel.cursor {
            ON_SELECTION.c()
        } else {
            DIM_TEXT.c()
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
                            if i == c.cursor {
                                ON_SELECTION.c()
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
/// Size of the popup while nothing is open: the tabs, one line and the button.
const POPUP_EMPTY_W: f32 = 400.0;
const POPUP_EMPTY_H: f32 = 140.0;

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
            // The sessions of PuTTY and SuperPuTTY are read again in the background.
            self.refresh_foreign();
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
        crate::connview::mark_remembered_rdp(&mut manage, &self.config.connections, |name| {
            rdp_has.iter().any(|n| n.eq_ignore_ascii_case(name))
        });
        let files = self.linked.heads(&self.config.connections);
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
            flat: self.config.settings.window.connections_flat,
            superputty_folder: &self.config.settings.window.superputty_folder,
            files: &files,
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
                linked: &[],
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
            let form = match self.conn_views.get(&id).and_then(|v| v.form.as_ref()) {
                None => Form::None,
                Some(f) if f.multi.is_some() => Form::Multi,
                Some(_) => Form::One,
            };
            // Ctrl+A in the search field chooses all shown connections (Ctrl+Backspace empties the search).
            let select_all = form == Form::None && mods.ctrl && !mods.shift && key == egui::Key::A;
            if altgr || (inputs::field_uses(key, mods) && !select_all) {
                return true;
            }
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
        // The popup is about what is open: it starts on "Offen" (a block starts on "Verwalten").
        self.conn_views.insert(
            POPUP_CONN,
            crate::connview::ConnView {
                section: Section::Open,
                ..Default::default()
            },
        );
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
        // Nothing open and the list "Offen" shown: a small popup with the one next step, not the whole field.
        let empty = self
            .conn_views
            .get(&POPUP_CONN)
            .is_some_and(|v| v.section == Section::Open && v.form.is_none())
            && self.open_rows().is_empty();
        let (want_w, want_h, min_h) = if empty {
            (POPUP_EMPTY_W, POPUP_EMPTY_H, POPUP_EMPTY_H)
        } else {
            (POPUP_W, POPUP_H, 160.0)
        };
        let w = want_w.min(area.width() - 8.0).max(200.0);
        let h = want_h.min(bar.min.y - area.min.y - 8.0).max(min_h);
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
                // The section is for managing; the open ones are in the status bar popup.
                section: crate::connview::Section::Manage,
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
                // Next to the active block of that tab, as every new block (`opening.rs`).
                self.add_beside_active(tab, spec, area)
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

    /// "In neuem Tab verbinden": a new tab with one block for `target` in the window of connections block `block`.
    fn open_connect_tab(
        &mut self,
        block: Option<BlockId>,
        target: Target,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let win = block
            .filter(|b| *b != POPUP_CONN && *b != SETTINGS_CONN)
            .and_then(|b| self.session.locate_block(b))
            .map_or(self.win.id, |(w, _)| w);
        // The slim window of a detached block has no tabs: the window worked in last takes the new one.
        let window = if self.window_is_detached(win) {
            self.recent_windows().first().copied().unwrap_or(win)
        } else {
            win
        };
        let dest = TabDest {
            window,
            tab: None,
            window_tab: None,
            window_number: None,
            tab_label: String::new(),
            active: false,
        };
        self.open_group_in(block, std::slice::from_ref(&target), &dest, area, m, ppp);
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
                    v.select_after_save(name);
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
        if let Ok(id) = self.add_beside_active(tab, spec, area) {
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
            ConnCmd::OpenNewTab(target) => {
                if block == Some(POPUP_CONN) {
                    self.close_status_popup();
                }
                self.open_connect_tab(block, target, area, m, ppp);
            }
            ConnCmd::SetFlat(flat) => {
                if let Err(e) = tangram_config::set_setting(
                    &self.config.paths,
                    "window",
                    "connections_flat",
                    flat,
                ) {
                    self.notify(
                        NoticeSource::Config,
                        true,
                        t::conn::list_view_not_saved(e.text()),
                    );
                } else {
                    self.config.settings.window.connections_flat = flat;
                }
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
                // PuTTY and SuperPuTTY: in the background, the list shows the new state when it is read.
                self.refresh_foreign();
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
            ConnCmd::SaveTeam(save) => self.save_team(block, *save, ctx),
            ConnCmd::RemoveTeamOverrides { kind, id } => {
                self.remove_team_overrides(block, kind, &id, ctx);
            }
            ConnCmd::FoldFile { id, folded } => self.fold_linked_file(&id, folded),
            ConnCmd::WriteTeam {
                file,
                changes,
                form,
            } => self.write_team(block, &file, changes, form, ctx),
            ConnCmd::WriteTeamMany(writes) => self.write_team_many(block, writes, ctx),
            ConnCmd::CopyToTeam {
                dest,
                entries,
                same,
            } => self.copy_to_team(block, dest, entries, same, ctx),
            ConnCmd::LinkFile => self.link_file_form(),
            ConnCmd::ManageFiles => {
                self.open_settings(Some(crate::settings::SectionId::Connections));
            }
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
            ConnCmd::ImportApply(entries) => self.import_connections(block, &entries, ctx),
            ConnCmd::SaveMany { ops, skipped } => self.save_many(block, &ops, skipped, ctx),
            ConnCmd::DeleteMany(plan) => self.delete_many(block, &plan, ctx),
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

    /// Appends the checked sessions of the import preview to `connections.toml` (nothing else changes).
    fn import_connections(
        &mut self,
        block: Option<BlockId>,
        entries: &[tangram_config::mobaxterm::ImportEntry],
        ctx: &egui::Context,
    ) {
        match tangram_config::import_entries(&self.config.paths, entries) {
            Ok(n) => {
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.import = None;
                    v.section = Section::Manage;
                    v.select_after_import(
                        &entries
                            .iter()
                            .map(|e| e.name().to_owned())
                            .collect::<Vec<_>>(),
                    );
                }
                self.reload_connections(ctx);
                self.set_conn_info(block, t::import::info_done(n), false);
            }
            Err(e) => {
                if let Some(p) = block
                    .and_then(|b| self.conn_views.get_mut(&b))
                    .and_then(|v| v.import_panel())
                {
                    p.error = Some(t::import::err_not_saved(e.text()));
                }
            }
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
                if !remove && let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.select_after_save(&name);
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
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.select_after_save(&name);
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
    fn the_source_chip_never_covers_the_name() {
        let right = 400.0;
        // Plenty of room: the name whole, the chip drawn.
        let (room, chip) = name_and_chip(120.0, 70.0, 10.0, right, 100.0);
        assert!(chip);
        assert_eq!(room, 120.0);
        // Less room: the name is cut to what is left beside the chip.
        let (room, chip) = name_and_chip(300.0, 70.0, 10.0, right, 100.0);
        assert!(chip);
        assert!(room >= 100.0 && 10.0 + room + 70.0 + 8.0 <= right + 0.01);
        // A narrow row: the chip leaves, the name takes the whole row (it is cut at the end).
        let (room, chip) = name_and_chip(300.0, 70.0, 10.0, 150.0, 100.0);
        assert!(!chip);
        assert_eq!(room, 140.0);
        // A short name keeps its place beside the chip even in a narrow row.
        let (room, chip) = name_and_chip(50.0, 70.0, 10.0, 150.0, 100.0);
        assert!(chip);
        assert_eq!(room, 50.0);
        // Nothing negative, whatever the width.
        let (room, _) = name_and_chip(50.0, 70.0, 10.0, 5.0, 100.0);
        assert_eq!(room, 0.0);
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
