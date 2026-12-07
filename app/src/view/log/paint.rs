//! Drawing and mouse of the log view: tool line, message (file missing, error), filter bar,
//! the lines (only the visible ones are laid out), the "new lines" hint and the scroll bar.

use std::ops::Range;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
    pos2, text::LayoutJob, vec2,
};

use super::filter::{self, SLOTS};
use super::model::Line;
use super::rules::LogColor;
use super::{Field, LogView, PatternField};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_proto::pipe::Channel;

use crate::palette::{AppColor, Tok};
use crate::style;
use crate::tiles::BlockGeom;
use crate::view::lineedit::text_width;
use crate::view::ui::{self, font};
use crate::view::zscale::{mono, sc};
use crate::view::{Host, Painted, ViewAction};

const TOOL_H: f32 = 28.0;
const BAR_ROW_H: f32 = 28.0;
const STRIPE_W: f32 = 3.0;
const MATCH_BG: Tok = Tok(AppColor::SearchMatch);
const CURRENT_BORDER: Tok = Tok(AppColor::SearchCurrentBorder);

fn pointer_menu(ui: &egui::Ui) -> Rect {
    let pos = ui.input(|i| i.pointer.interact_pos()).unwrap_or(Pos2::ZERO);
    Rect::from_min_size(pos, Vec2::ZERO)
}

/// Colour of a level (stripe at the left, chips of the filter bar).
pub(super) fn level_color(slot: usize) -> Color32 {
    match slot {
        0 => ui::ERROR.c(),
        1 => ui::WARN.c(),
        2 => Tok(AppColor::ChipInfo).c(),
        3 => ui::MUTED.c(),
        _ => ui::DIM.c(),
    }
}

/// Fonts of the lines.
struct Fonts {
    regular: FontId,
    bold: FontId,
    row_h: f32,
    char_w: f32,
}

pub(super) fn paint(
    v: &mut LogView,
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
    let mut y = body.min.y;
    let mut wait: Option<Duration> = None;

    // ----- tool line ---------------------------------------------------------------------
    let bar = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), sc(TOOL_H)));
    y += sc(TOOL_H);
    toolbar(v, host, ui, &p, bar);

    // ----- message -----------------------------------------------------------------------
    let message = if let Some(e) = &v.error {
        Some((e.clone(), true))
    } else if v.missing {
        Some((t::log::missing(), false))
    } else {
        None
    };
    if let Some((text, error)) = message {
        let color = if error { ui::ERROR.c() } else { ui::TEXT.c() };
        let galley = p.layout_t(
            &text,
            font(12.5),
            color,
            (body.width() - sc(28.0)).max(sc(40.0)),
        );
        let h = galley.size().y + sc(10.0);
        let r = Rect::from_min_size(
            pos2(body.min.x + sc(6.0), y + sc(2.0)),
            vec2(body.width() - sc(12.0), h),
        );
        p.rect_filled(
            r,
            style::round(style::RADIUS_SM),
            if error {
                ui::NOTICE_ERROR.c()
            } else {
                ui::NOTICE.c()
            },
        );
        p.galley(pos2(r.min.x + sc(8.0), r.min.y + sc(5.0)), galley, color);
        y += h + sc(4.0);
    }

    // ----- filter bar --------------------------------------------------------------------
    if v.filter_open {
        let r = Rect::from_min_size(pos2(body.min.x, y), vec2(body.width(), sc(BAR_ROW_H * 3.0)));
        y += sc(BAR_ROW_H * 3.0);
        filter_bar(v, host, ui, &p, r, active);
        p.line_segment(
            [pos2(body.min.x, y - 0.5), pos2(body.max.x, y - 0.5)],
            Stroke::new(1.0, ui::LINE),
        );
    }

    // ----- the lines ---------------------------------------------------------------------
    let list = Rect::from_min_max(pos2(body.min.x, y), body.max);
    lines(v, host, ui, &p, list, active);

    if v.follow_job.is_some() && now.duration_since(v.opened) > Duration::from_millis(150) {
        p.text_t(
            list.center(),
            Align2::CENTER_CENTER,
            t::log::opening(),
            font(13.0),
            ui::DIM.c(),
        );
        wait = Some(Duration::from_millis(150));
    }
    let _ = block;
    Painted { wait }
}

/// Width the path in the toolbar keeps before the line count is left out.
const MIN_PATH_W: f32 = 70.0;

fn toolbar(v: &mut LogView, host: &mut Host, ui: &egui::Ui, p: &egui::Painter, bar: Rect) {
    let block = host.block;
    let cy = bar.center().y;
    p.line_segment(
        [
            pos2(bar.min.x, bar.max.y - 0.5),
            pos2(bar.max.x, bar.max.y - 0.5),
        ],
        Stroke::new(1.0, ui::LINE),
    );
    let b = Rect::from_center_size(pos2(bar.min.x + sc(16.0), cy), vec2(sc(22.0), sc(22.0)));
    let (icon, tip) = if v.live {
        ("pause", t::log::tip_pause())
    } else {
        ("play", t::log::tip_follow())
    };
    if ui::icon_button(
        ui,
        p,
        b,
        Id::unique(("log-follow", block)),
        icon,
        &tip,
        false,
    ) {
        if v.live {
            v.live = false;
        } else {
            v.go_to_end();
        }
    }
    // Buttons at the right.
    let mut x = bar.max.x - sc(16.0);
    let filter_r = Rect::from_center_size(pos2(x, cy), vec2(sc(22.0), sc(22.0)));
    x -= sc(26.0);
    let wrap_r = Rect::from_center_size(pos2(x, cy), vec2(sc(22.0), sc(22.0)));
    x -= sc(18.0);
    if ui::icon_button(
        ui,
        p,
        filter_r,
        Id::unique(("log-filter", block)),
        "filter",
        &t::log::tip_filter(),
        v.filter_open,
    ) {
        if v.filter_open {
            v.close_filter();
        } else {
            v.open_filter(Field::Show);
        }
    }
    if ui::icon_button(
        ui,
        p,
        wrap_r,
        Id::unique(("log-wrap", block)),
        "text-width",
        &t::log::tip_wrap(),
        v.wrap,
    ) {
        v.wrap = !v.wrap;
        v.hscroll = 0.0;
    }
    // Output of a command: standard output and standard error on or off.
    let command = v.stream.as_ref().filter(|s| s.command).map(|s| s.hidden);
    if let Some(hidden) = command {
        let w = sc(46.0);
        for (i, channel) in [(1, Channel::Err), (0, Channel::Out)] {
            let r = Rect::from_min_size(pos2(x - w, cy - sc(10.0)), vec2(w, sc(20.0)));
            let (label, tip, id) = if i == 0 {
                (t::log::toggle_stdout(), t::log::tip_stdout(), "log-stdout")
            } else {
                (t::log::toggle_stderr(), t::log::tip_stderr(), "log-stderr")
            };
            if toggle(
                ui,
                p,
                r,
                Id::unique((id, block)),
                &label.resolve(),
                !hidden[i],
                &tip,
            ) {
                v.toggle_channel(channel);
            }
            x -= w + sc(4.0);
        }
        x -= sc(6.0);
    }
    let n = v.lines.len();
    let status = if v.lines.is_empty() {
        Text::data("")
    } else {
        t::log::lines_loaded(group(n as u64))
    };
    // The line count is left out when it would take the room of the path (narrow block).
    let path_left = bar.min.x + sc(32.0);
    let mut sw = text_width(p, &status.resolve(), &font(12.0));
    if x - sw - sc(10.0) - path_left < sc(MIN_PATH_W) {
        sw = 0.0;
    } else {
        p.text_t(
            pos2(x, cy),
            Align2::RIGHT_CENTER,
            &status,
            font(12.0),
            ui::DIM.c(),
        );
    }
    let path_clip = Rect::from_min_max(
        pos2(path_left, bar.min.y),
        pos2(x - if sw > 0.0 { sw + sc(10.0) } else { 0.0 }, bar.max.y),
    );
    if path_clip.width() > 20.0 {
        // A stream has no path: its command line, or what it is.
        let shown = if v.stream.is_some() {
            Text::data(v.name.as_str())
        } else {
            Text::data(v.path.as_str())
        };
        p.with_clip_rect(path_clip.intersect(p.clip_rect())).text_t(
            pos2(path_clip.min.x, cy),
            Align2::LEFT_CENTER,
            shown,
            font(12.5),
            ui::DIM.c(),
        );
    }
}

/// `12345` as `12.345`.
pub(super) fn group(n: u64) -> Text {
    ui::group(n)
}

/// A small text toggle ("Aa", ".*"); returns whether it was clicked.
fn toggle(
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    id: Id,
    label: &str,
    on: bool,
    tip: &Text,
) -> bool {
    let resp = ui.interact(r, id, Sense::CLICK).on_hover_t(tip);
    if on {
        p.rect_filled(r, style::round(style::RADIUS_SM), ui::SELECTED.c());
    } else if resp.hovered() {
        p.rect_filled(r, style::round(style::RADIUS_SM), ui::HOVER.c());
    }
    p.text_t(
        r.center(),
        Align2::CENTER_CENTER,
        Text::data(label),
        mono(11.5),
        if on { ui::STRONG.c() } else { ui::DIM.c() },
    );
    resp.clicked()
}

/// A pattern field with label and its toggles. Returns whether the pattern changed.
#[allow(clippy::too_many_arguments)]
fn pattern_field(
    v: &mut LogView,
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    which: Field,
    label: &Text,
    hint: &Text,
    error: Option<&str>,
    active: bool,
    block: tangram_layout::BlockId,
) -> bool {
    let cy = r.center().y;
    let lw = text_width(p, &label.resolve(), &font(12.0)) + sc(8.0);
    p.text_t(
        pos2(r.min.x, cy),
        Align2::LEFT_CENTER,
        label,
        font(12.0),
        ui::DIM.c(),
    );
    let field = Rect::from_min_max(
        pos2(r.min.x + lw, r.min.y + sc(3.0)),
        pos2(r.max.x - sc(50.0), r.max.y - sc(3.0)),
    );
    let case_r = Rect::from_min_size(
        pos2(r.max.x - sc(48.0), r.min.y + sc(4.0)),
        vec2(sc(22.0), r.height() - sc(8.0)),
    );
    let regex_r = Rect::from_min_size(
        pos2(r.max.x - sc(24.0), r.min.y + sc(4.0)),
        vec2(sc(22.0), r.height() - sc(8.0)),
    );
    let mut changed = false;
    let focused = v.focus == Some(which);
    {
        let f: &mut PatternField = match which {
            Field::Show => &mut v.show,
            Field::Hide => &mut v.hide,
            Field::Search => &mut v.search,
        };
        if toggle(
            ui,
            p,
            case_r,
            Id::unique(("log-case", block, which as u8)),
            "Aa",
            f.case_sensitive,
            &t::log::tip_case(),
        ) {
            f.case_sensitive = !f.case_sensitive;
            changed = true;
        }
        if toggle(
            ui,
            p,
            regex_r,
            Id::unique(("log-regex", block, which as u8)),
            ".*",
            f.regex,
            &t::log::tip_regex(),
        ) {
            f.regex = !f.regex;
            changed = true;
        }
        if field.width() < 30.0 {
            return changed;
        }
        p.rect_filled(field, style::round(style::RADIUS_SM), ui::FIELD.c());
        let border = if error.is_some() {
            ui::ERROR
        } else if focused {
            ui::FIELD_FOCUS
        } else {
            ui::FIELD_BORDER
        };
        p.rect_stroke(
            field,
            style::round(style::RADIUS_SM),
            Stroke::new(if error.is_some() { 1.5 } else { 1.0 }, border),
            StrokeKind::Inside,
        );
        let inner = field.shrink2(vec2(sc(6.0), 0.0));
        let mut resp = ui.interact(
            field,
            Id::unique(("log-field", block, which as u8)),
            Sense::CLICK,
        );
        if let Some(e) = error {
            resp = resp.on_hover_t(t::log::tip_bad_regex(e));
        }
        if crate::view::lineedit::context_menu(&resp, &mut f.edit) {
            changed = true;
        }
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let s = f.scroll;
            f.edit
                .click(p, &font(13.0), pos.x - inner.min.x - sc(2.0) + s, false);
        }
        if f.edit.text().is_empty() && !focused {
            p.with_clip_rect(inner.intersect(p.clip_rect())).text_t(
                pos2(inner.min.x + sc(2.0), cy),
                Align2::LEFT_CENTER,
                hint,
                font(12.5),
                ui::MUTED.c(),
            );
        }
        let mut scroll = f.scroll;
        f.edit.paint(
            p,
            inner,
            &font(13.0),
            ui::TEXT.c(),
            ui::TEXT_SELECTION.c(),
            (focused && active).then(|| ui::TEXT.c()),
            &mut scroll,
        );
        f.scroll = scroll;
        if resp.clicked() {
            v.focus = Some(which);
        }
    }
    changed
}

fn filter_bar(
    v: &mut LogView,
    host: &mut Host,
    ui: &egui::Ui,
    p: &egui::Painter,
    r: Rect,
    active: bool,
) {
    let block = host.block;
    // ----- row 1: levels, count, close
    let row1 = Rect::from_min_size(r.min, vec2(r.width(), sc(BAR_ROW_H)));
    let cy = row1.center().y;
    let close = Rect::from_center_size(pos2(row1.max.x - sc(16.0), cy), vec2(sc(20.0), sc(20.0)));
    if ui::icon_button(
        ui,
        p,
        close,
        Id::unique(("log-filter-x", block)),
        "xmark",
        &t::log::tip_filter_close(),
        false,
    ) {
        v.close_filter();
        return;
    }
    let count = t::log::count_of(
        group(v.lines.shown_len() as u64),
        group(v.lines.len() as u64),
    );
    let counts = v.lines.counts();
    let mut x = row1.min.x + 8.0;
    let mut toggled = None;
    for s in 0..SLOTS {
        let label = t::log::level_count(group(counts[s] as u64), filter::slot_label(s));
        let w = text_width(p, &label.resolve(), &font(12.0)) + sc(22.0);
        let chip = Rect::from_min_size(
            pos2(x, row1.min.y + sc(4.0)),
            vec2(w, sc(BAR_ROW_H) - sc(8.0)),
        );
        x += w + sc(4.0);
        let shown = !v.hidden_levels[s];
        let resp = ui
            .interact(chip, Id::unique(("log-level", block, s)), Sense::CLICK)
            .on_hover_t(&if shown {
                t::log::tip_level_shown()
            } else {
                t::log::tip_level_hidden()
            });
        let c = level_color(s);
        if shown {
            p.rect_filled(chip, style::round(style::RADIUS_SM), c.gamma_multiply(0.18));
        } else if resp.hovered() {
            p.rect_filled(chip, style::round(style::RADIUS_SM), ui::HOVER.c());
        }
        p.rect_stroke(
            chip,
            style::round(style::RADIUS_SM),
            Stroke::new(1.0, if shown { c } else { ui::LINE.c() }),
            StrokeKind::Inside,
        );
        p.circle_filled(
            pos2(chip.min.x + sc(9.0), chip.center().y),
            sc(3.5),
            if shown { c } else { ui::MUTED.c() },
        );
        p.text_t(
            pos2(chip.min.x + sc(16.0), chip.center().y),
            Align2::LEFT_CENTER,
            &label,
            font(12.0),
            if shown { ui::TEXT.c() } else { ui::MUTED.c() },
        );
        if resp.clicked() {
            toggled = Some(s);
        }
    }
    // The count only where the level chips leave room for it (narrow block, long labels).
    let count_w = text_width(p, &count.resolve(), &font(12.0));
    if close.min.x - sc(8.0) - count_w >= x + sc(4.0) {
        p.text_t(
            pos2(close.min.x - sc(8.0), cy),
            Align2::RIGHT_CENTER,
            &count,
            font(12.0),
            ui::DIM.c(),
        );
    }
    if let Some(s) = toggled {
        v.hidden_levels[s] = !v.hidden_levels[s];
        v.apply_filter();
    }

    // ----- row 2: show / hide
    let row2 = Rect::from_min_size(
        pos2(r.min.x + sc(8.0), r.min.y + sc(BAR_ROW_H)),
        vec2(r.width() - sc(16.0), sc(BAR_ROW_H)),
    );
    let half = (row2.width() - sc(10.0)) / 2.0;
    let left = Rect::from_min_size(row2.min, vec2(half, sc(BAR_ROW_H)));
    let right = Rect::from_min_size(
        pos2(row2.min.x + half + sc(10.0), row2.min.y),
        vec2(half, sc(BAR_ROW_H)),
    );
    let e_show = v.errors.show.clone();
    let e_hide = v.errors.hide.clone();
    if pattern_field(
        v,
        ui,
        p,
        left,
        Field::Show,
        &t::log::label_show(),
        &t::log::hint_show(),
        e_show.as_deref(),
        active,
        block,
    ) {
        v.apply_filter();
    }
    if pattern_field(
        v,
        ui,
        p,
        right,
        Field::Hide,
        &t::log::label_hide(),
        &t::log::hint_hide(),
        e_hide.as_deref(),
        active,
        block,
    ) {
        v.apply_filter();
    }

    // ----- row 3: search, context
    let row3 = Rect::from_min_size(
        pos2(r.min.x + sc(8.0), r.min.y + sc(2.0 * BAR_ROW_H)),
        vec2(r.width() - sc(16.0), sc(BAR_ROW_H)),
    );
    let left = Rect::from_min_size(row3.min, vec2(half, sc(BAR_ROW_H)));
    let e_search = v.search_error.clone();
    if pattern_field(
        v,
        ui,
        p,
        left,
        Field::Search,
        &t::log::label_search(),
        &t::log::hint_search(),
        e_search.as_deref(),
        active,
        block,
    ) {
        v.field_changed(Field::Search);
    }
    let cy3 = row3.center().y;
    let mut x = row3.min.x + half + sc(10.0);
    let up = Rect::from_center_size(pos2(x + sc(10.0), cy3), vec2(sc(20.0), sc(20.0)));
    let down = Rect::from_center_size(pos2(x + sc(32.0), cy3), vec2(sc(20.0), sc(20.0)));
    if ui::icon_button(
        ui,
        p,
        up,
        Id::unique(("log-find-up", block)),
        "chevron-up",
        &t::log::tip_prev_hit(),
        false,
    ) {
        v.find_next(false);
    }
    if ui::icon_button(
        ui,
        p,
        down,
        Id::unique(("log-find-down", block)),
        "chevron-down",
        &t::log::tip_next_hit(),
        false,
    ) {
        v.find_next(true);
    }
    x += sc(50.0);
    if v.not_found {
        p.text_t(
            pos2(x, cy3),
            Align2::LEFT_CENTER,
            t::log::no_hit(),
            font(12.0),
            ui::WARN.c(),
        );
    }
    // Context stepper at the right.
    let plus = Rect::from_center_size(pos2(row3.max.x - sc(10.0), cy3), vec2(sc(20.0), sc(20.0)));
    let num = pos2(plus.min.x - sc(12.0), cy3);
    let minus = Rect::from_center_size(pos2(plus.min.x - sc(34.0), cy3), vec2(sc(20.0), sc(20.0)));
    p.text_t(
        num,
        Align2::CENTER_CENTER,
        Text::data(v.context.to_string()),
        font(12.5),
        ui::TEXT.c(),
    );
    p.text_t(
        pos2(minus.min.x - sc(6.0), cy3),
        Align2::RIGHT_CENTER,
        t::log::context(),
        font(12.0),
        ui::DIM.c(),
    );
    if ui::icon_button(
        ui,
        p,
        minus,
        Id::unique(("log-ctx-minus", block)),
        "minus",
        &t::log::tip_ctx_less(),
        false,
    ) && v.context > 0
    {
        v.context -= 1;
        v.apply_filter();
    }
    if ui::icon_button(
        ui,
        p,
        plus,
        Id::unique(("log-ctx-plus", block)),
        "plus",
        &t::log::tip_ctx_more(),
        false,
    ) && v.context < filter::MAX_CONTEXT
    {
        v.context += 1;
        v.apply_filter();
    }
}

/// Byte ranges of search matches in `text`.
fn search_ranges(re: Option<&regex::Regex>, text: &str) -> Vec<Range<usize>> {
    re.map(|r| {
        r.find_iter(text)
            .filter(|m| !m.is_empty())
            .map(|m| m.range())
            .take(256)
            .collect()
    })
    .unwrap_or_default()
}

/// The layout of one line: rule colours, bold, search matches.
fn line_job(v: &LogView, l: &Line, fonts: &Fonts, wrap: Option<f32>, dim: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    if let Some(w) = wrap {
        job.wrap.max_width = w;
        job.wrap.break_anywhere = true;
    }
    if l.marker.is_some() {
        tangram_i18n_egui::append(
            &mut job,
            Text::data(format!(
                "—— {} ——",
                l.marker
                    .map_or_else(|| l.text.to_string(), |m| m.text().resolve())
            )),
            0.0,
            egui::TextFormat {
                font_id: fonts.regular.clone(),
                color: ui::MUTED.c(),
                italics: true,
                ..Default::default()
            },
        );
        return job;
    }
    let text: &str = &l.text;
    let st = v.rules.style(text);
    // Standard error of a command in the error colour, unless a rule colours the line.
    let plain = if l.channel == Some(Channel::Err) {
        AppColor::ErrorText
    } else {
        AppColor::Text
    };
    let base = st.line.unwrap_or(super::rules::Style {
        color: LogColor::Palette(plain),
        bold: false,
    });
    // Search matches only while the bar with the search field is open.
    let found = search_ranges(v.search_regex().filter(|_| v.filter_open), text);
    // Boundaries of all parts.
    let mut cuts: Vec<usize> = vec![0, text.len()];
    for s in &st.spans {
        cuts.push(s.range.start);
        cuts.push(s.range.end);
    }
    for r in &found {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    cuts.sort_unstable();
    cuts.dedup();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a >= b || !text.is_char_boundary(a) || !text.is_char_boundary(b) {
            continue;
        }
        let style = st
            .spans
            .iter()
            .find(|s| s.range.start <= a && b <= s.range.end)
            .map_or(base, |s| s.style);
        let hit = found.iter().any(|r| r.start <= a && b <= r.end);
        tangram_i18n_egui::append(
            &mut job,
            Text::data(&text[a..b]),
            0.0,
            egui::TextFormat {
                font_id: if style.bold || base.bold {
                    fonts.bold.clone()
                } else {
                    fonts.regular.clone()
                },
                color: if dim {
                    style.color.color().gamma_multiply(0.55)
                } else {
                    style.color.color()
                },
                background: if hit {
                    MATCH_BG.c()
                } else {
                    Color32::TRANSPARENT
                },
                ..Default::default()
            },
        );
    }
    job
}

fn fonts(host: &Host) -> Fonts {
    let size = host.app.config.settings.terminal.font_size.clamp(8.0, 32.0)
        * 0.95
        * crate::view::zscale::get();
    Fonts {
        regular: FontId::new(size, FontFamily::Monospace),
        bold: FontId::new(size, FontFamily::Name(crate::fonts::MONO_BOLD.into())),
        row_h: (size * 1.4).round(),
        char_w: size * 0.6,
    }
}

#[allow(clippy::too_many_lines)]
fn lines(
    v: &mut LogView,
    host: &mut Host,
    ui: &egui::Ui,
    p: &egui::Painter,
    list: Rect,
    active: bool,
) {
    let block = host.block;
    let lp = p.with_clip_rect(list.intersect(p.clip_rect()));
    v.lines.refresh();
    let f = fonts(host);
    let n = v.lines.shown_len();
    v.page_rows = ((list.height() / f.row_h).floor() as usize).max(1);

    // Gutter: level stripe and line numbers.
    let last_no = v.lines.get(v.lines.end_seq() - 1).and_then(|l| {
        v.lines.number(l).or_else(|| {
            v.lines
                .get(v.lines.end_seq() - 2)
                .and_then(|l| v.lines.number(l))
        })
    });
    // Widest number seen so far (older generations may have longer numbers than the end).
    let digits = last_no
        .map_or(0, |n| n.to_string().len().max(3))
        .max(v.num_digits);
    let gutter = sc(STRIPE_W)
        + sc(6.0)
        + if digits > 0 {
            digits as f32 * f.char_w + sc(10.0)
        } else {
            0.0
        };
    let text_x = list.min.x + gutter + sc(4.0);
    let text_w = (list.max.x - sc(10.0) - text_x).max(sc(40.0));
    let wrap = v.wrap.then_some(text_w);

    let resp = ui.interact(
        list,
        Id::unique(("log-list", block)),
        Sense::click_and_drag(),
    );
    let hovered = ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| list.contains(pos)));
    let mut wheel = 0.0;
    let mut hwheel = 0.0;
    if hovered {
        let d = ui.input(|i| i.smooth_scroll_delta);
        let shift = ui.input(|i| i.modifiers.shift);
        if shift && d.x == 0.0 {
            hwheel = d.y;
        } else {
            wheel = d.y;
            hwheel = d.x;
        }
    }
    let delta = v.scroll_by - wheel;
    v.scroll_by = 0.0;
    if delta < 0.0 {
        v.scroll_dir = -1;
    } else if delta > 0.0 {
        v.scroll_dir = 1;
    }

    if n == 0 {
        let text =
            if v.follow_job.is_some() || v.events.is_none() && v.error.is_none() && !v.missing {
                Text::data("")
            } else if v.lines.is_empty() {
                if v.missing {
                    Text::data("")
                } else {
                    t::log::empty()
                }
            } else {
                t::log::no_match()
            };
        lp.text_t(
            list.min + vec2(sc(12.0), sc(14.0)),
            Align2::LEFT_TOP,
            &text,
            font(13.0),
            ui::DIM.c(),
        );
        if resp.secondary_clicked() {
            host.act(ViewAction::Menu {
                rows: v.context_rows(block),
                at: pointer_menu(ui),
            });
        }
        return;
    }

    // Height of the i-th shown line.
    let height = |v: &LogView, i: usize| -> f32 {
        match (wrap, v.lines.shown(i).and_then(|s| v.lines.get(s))) {
            (Some(_), Some(l)) if l.marker.is_none() && l.text.len() as f32 * f.char_w > text_w => {
                let job = line_job(v, l, &f, wrap, false);
                lp.layout_job_t(job).size().y.max(f.row_h)
            }
            _ => f.row_h,
        }
    };

    // ----- where the view starts
    if delta < 0.0 && v.live {
        v.live = false;
    }
    let (mut idx, mut off);
    if v.live {
        // From the bottom up.
        let mut i = n;
        let mut h = 0.0;
        while i > 0 && h < list.height() {
            i -= 1;
            h += height(v, i);
        }
        idx = i;
        off = (h - list.height()).max(0.0);
    } else {
        idx = v.lines.shown_index(v.top).min(n - 1);
        off = v.top_off + delta;
        while off < 0.0 && idx > 0 {
            idx -= 1;
            off += height(v, idx);
        }
        off = off.max(0.0);
        while idx + 1 < n && off >= height(v, idx) {
            off -= height(v, idx);
            idx += 1;
        }
        // Not past the end: fill the view from the bottom.
        let mut h = -off;
        let mut i = idx;
        while i < n && h < list.height() {
            h += height(v, i);
            i += 1;
        }
        if h < list.height() {
            let mut i = n;
            let mut h = 0.0;
            while i > 0 && h < list.height() {
                i -= 1;
                h += height(v, i);
            }
            idx = i;
            off = (h - list.height()).max(0.0);
            // Scrolled down to the very end: follow again.
            if delta > 0.0 && !v.lines.bottom_cut {
                v.live = true;
                v.unseen = 0;
            }
        }
    }
    v.top = v.lines.shown(idx).unwrap_or(v.top);
    v.top_off = off;
    if v.live {
        v.unseen = 0;
    }

    // ----- draw
    let sel = v.sel.map(|(a, b)| (a.min(b), a.max(b)));
    let mut yy = list.min.y - off;
    let mut i = idx;
    let mut rows: Vec<(Rect, i64)> = Vec::new();
    let mut max_w: f32 = 0.0;
    let x0 = text_x - if v.wrap { 0.0 } else { v.hscroll };
    let text_clip = Rect::from_min_max(
        pos2(text_x - sc(2.0), list.min.y),
        pos2(list.max.x - sc(8.0), list.max.y),
    );
    while i < n && yy < list.max.y {
        let Some(seq) = v.lines.shown(i) else { break };
        let Some(l) = v.lines.get(seq) else { break };
        // Context lines (shown only because of a hit nearby) are dimmed.
        let context = v.lines.filter().is_active() && !l.hit;
        let job = line_job(v, l, &f, wrap, context);
        let galley = lp.layout_job_t(job);
        let h = galley.size().y.max(f.row_h);
        let r = Rect::from_min_size(pos2(list.min.x, yy), vec2(list.width() - sc(8.0), h));
        max_w = max_w.max(galley.size().x);
        let selected = sel.is_some_and(|(a, b)| a <= seq && seq <= b);
        if selected {
            lp.rect_filled(r, 0.0, ui::SELECTED.c());
        }
        if v.found == Some(seq) {
            lp.rect_stroke(
                r.shrink(0.5),
                0.0,
                Stroke::new(1.0, CURRENT_BORDER),
                StrokeKind::Inside,
            );
        }
        if l.marker.is_none() {
            let s = filter::slot(l.level);
            if s != filter::NO_LEVEL {
                let c = level_color(s);
                lp.rect_filled(
                    Rect::from_min_size(
                        pos2(list.min.x + sc(2.0), yy + sc(1.0)),
                        vec2(sc(STRIPE_W), h - sc(2.0)),
                    ),
                    1.0,
                    c,
                );
            }
            if let Some(no) = v.lines.number(l) {
                let d = no.to_string().len();
                if d > v.num_digits {
                    v.num_digits = d;
                }
            }
            if digits > 0
                && let Some(no) = v.lines.number(l)
            {
                lp.text_t(
                    pos2(text_x - sc(10.0), yy + f.row_h / 2.0),
                    Align2::RIGHT_CENTER,
                    Text::data(no.to_string()),
                    f.regular.clone(),
                    ui::MUTED.c(),
                );
            }
        }
        let tp = if l.marker.is_some() {
            pos2(
                text_x.max(list.center().x - galley.size().x / 2.0),
                yy + (h - galley.size().y) / 2.0,
            )
        } else {
            pos2(
                x0,
                yy + (f.row_h - galley.rows.first().map_or(f.row_h, |r| r.height())) / 2.0,
            )
        };
        lp.with_clip_rect(text_clip.intersect(lp.clip_rect()))
            .galley(tp, galley, ui::TEXT.c());
        rows.push((r, seq));
        yy += h;
        i += 1;
    }
    // ----- loading on demand (only where the user scrolls to; consumed by a started load)
    let (above, below) = super::wanted_loads(v.live, v.scroll_dir, idx, n, i);
    if (above && v.load_above()) || (below && v.load_below()) {
        v.scroll_dir = 0;
    }

    // ----- horizontal scroll (no wrap)
    if !v.wrap {
        let max_h = (max_w - text_w + sc(20.0)).max(0.0);
        v.hscroll = (v.hscroll - hwheel).clamp(0.0, max_h);
    }

    // ----- mouse
    let at = |pos: Pos2| {
        rows.iter()
            .find(|(r, _)| r.min.y <= pos.y && pos.y < r.max.y)
            .map(|(_, s)| *s)
    };
    let mods = ui.input(|i| i.modifiers);
    if resp.clicked() || resp.drag_started() {
        v.focus = None;
        if let Some(pos) = resp.interact_pointer_pos()
            && let Some(seq) = at(pos)
        {
            v.sel = Some(match (v.sel, mods.shift) {
                (Some((a, _)), true) => (a, seq),
                _ => (seq, seq),
            });
        } else if resp.clicked() {
            v.sel = None;
        }
    } else if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some((a, _)) = v.sel
    {
        if let Some(seq) = at(pos) {
            v.sel = Some((a, seq));
        }
        // Dragging above/below the list scrolls.
        if pos.y < list.min.y + sc(4.0) {
            v.live = false;
            v.scroll_by -= f.row_h;
        } else if pos.y > list.max.y - sc(4.0) {
            v.scroll_by += f.row_h;
        }
    }
    if resp.secondary_clicked() {
        if let Some(pos) = resp.interact_pointer_pos()
            && let Some(seq) = at(pos)
            && !sel.is_some_and(|(a, b)| a <= seq && seq <= b)
        {
            v.sel = Some((seq, seq));
        }
        host.act(ViewAction::Menu {
            rows: v.context_rows(block),
            at: pointer_menu(ui),
        });
    }
    let _ = active;

    // ----- "n new lines" hint
    if !v.live && (v.unseen > 0 || v.lines.bottom_cut) {
        let text = if v.unseen > 0 {
            t::log::new_lines(group(v.unseen as u64))
        } else {
            t::log::to_end()
        };
        let w = text_width(p, &text.resolve(), &font(12.5)) + sc(24.0);
        let r = Rect::from_min_size(
            pos2(list.max.x - w - sc(18.0), list.max.y - sc(34.0)),
            vec2(w, sc(24.0)),
        );
        let resp = ui
            .interact(r, Id::unique(("log-new", block)), Sense::CLICK)
            .on_hover_t(t::log::tip_follow());
        let fill = if resp.hovered() {
            ui::BTN_HOVER.c()
        } else {
            ui::PANEL.c()
        };
        lp.rect_filled(r, style::round(sc(12.0)), fill);
        lp.rect_stroke(
            r,
            style::round(sc(12.0)),
            Stroke::new(1.0, ui::ACCENT),
            StrokeKind::Inside,
        );
        lp.text_t(
            r.center(),
            Align2::CENTER_CENTER,
            &text,
            font(12.5),
            ui::TEXT.c(),
        );
        if resp.clicked() {
            v.go_to_end();
        }
    }

    // ----- scroll bar
    let visible_rows = rows.len().max(1);
    if n > visible_rows {
        let track = Rect::from_min_max(
            pos2(list.max.x - sc(7.0), list.min.y + sc(2.0)),
            pos2(list.max.x - sc(2.0), list.max.y - sc(2.0)),
        );
        let th = (track.height() * visible_rows as f32 / n as f32).max(sc(18.0));
        let span = (n - visible_rows).max(1) as f32;
        let ty = track.min.y + (track.height() - th) * (idx as f32 / span).min(1.0);
        let sresp = ui.interact(
            track.expand2(vec2(sc(3.0), 0.0)),
            Id::unique(("log-scroll", block)),
            Sense::click_and_drag(),
        );
        if (sresp.dragged() || sresp.clicked())
            && let Some(pos) = sresp.interact_pointer_pos()
        {
            let t =
                ((pos.y - track.min.y - th / 2.0) / (track.height() - th).max(1.0)).clamp(0.0, 1.0);
            let target = (t * span).round() as usize;
            v.scroll_dir = if target < idx { -1 } else { 1 };
            if t >= 1.0 && !v.lines.bottom_cut {
                v.live = true;
            } else {
                v.live = false;
                if let Some(s) = v.lines.shown(target.min(n - 1)) {
                    v.top = s;
                    v.top_off = 0.0;
                }
            }
        }
        lp.rect_filled(
            Rect::from_min_size(pos2(track.min.x, ty), vec2(track.width(), th)),
            2.5,
            ui::SCROLLBAR.c(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_are_grouped() {
        use tangram_i18n::Lang;
        assert_eq!(group(0).resolve_in(Lang::De), "0");
        assert_eq!(group(999).resolve_in(Lang::De), "999");
        assert_eq!(group(1000).resolve_in(Lang::De), "1.000");
        assert_eq!(group(1234567).resolve_in(Lang::De), "1.234.567");
        assert_eq!(group(1234567).resolve_in(Lang::En), "1,234,567");
    }
}
