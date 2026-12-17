//! Drawing and mouse of the log view: tool line, message (file missing, error), filter bar,
//! the lines (only the visible ones are laid out), the "new lines" hint and the scroll bar.

use std::ops::Range;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
    pos2, text::LayoutJob, vec2,
};

use super::chips;
use super::filter;
use super::model::Line;
use super::rows::{self, Item};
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
        let rows = if v.folded {
            1.0
        } else {
            1.0 + bar_plan(&p, body.width()).len() as f32
        };
        let r = Rect::from_min_size(
            pos2(body.min.x, y),
            vec2(body.width(), sc(BAR_ROW_H * rows)),
        );
        y += sc(BAR_ROW_H * rows);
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

/// Least width of the summary in the folded filter bar before the line count gives way.
const MIN_SUMMARY_W: f32 = 90.0;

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
            Sense::click_and_drag(),
        );
        if let Some(e) = error {
            resp = resp.on_hover_t(t::log::tip_bad_regex(e));
        }
        if crate::view::lineedit::context_menu(&resp, &mut f.edit) {
            changed = true;
        }
        let pressed =
            crate::view::lineedit::mouse(ui, &resp, &mut f.edit, p, &font(13.0), inner, f.scroll);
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
        if pressed {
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
    // Fold away / show the rows with the input fields.
    let fold = Rect::from_center_size(pos2(close.min.x - sc(12.0), cy), vec2(sc(20.0), sc(20.0)));
    let folded = v.folded;
    if ui::icon_button(
        ui,
        p,
        fold,
        Id::unique(("log-filter-fold", block)),
        if folded { "chevron-down" } else { "chevron-up" },
        &if folded {
            match v.field_error() {
                // No room for the summary: the button still tells about the bad regex.
                Some(e) => t::log::tip_bad_regex(e),
                None => t::log::tip_unfold(),
            }
        } else {
            t::log::tip_fold()
        },
        false,
    ) {
        v.set_folded(!folded);
        return;
    }
    let count = t::log::count_of(
        group(v.lines.shown_len() as u64),
        group(v.lines.len() as u64),
    );
    let counts = v.lines.counts();
    let x0 = row1.min.x + 8.0;
    let right = fold.min.x - sc(6.0);
    // The buttons: the levels in their order, "no level" at the end.
    let rules = v.rules.clone();
    let slots: Vec<usize> = (0..rules.levels().len())
        .chain([filter::NO_LEVEL])
        .collect();
    let labels: Vec<Text> = slots
        .iter()
        .map(|&s| {
            t::log::level_count(
                group(counts[s] as u64),
                rules
                    .levels()
                    .get(s)
                    .map_or_else(t::log::level_none, |l| l.label.clone()),
            )
        })
        .collect();
    let names: Vec<Text> = slots
        .iter()
        .map(|&s| {
            rules
                .levels()
                .get(s)
                .map_or_else(t::log::level_none, |l| l.label.clone())
        })
        .collect();
    let full_w: Vec<f32> = labels
        .iter()
        .map(|l| text_width(p, &l.resolve(), &font(12.0)) + sc(22.0))
        .collect();
    let compact_w: Vec<f32> = slots
        .iter()
        .map(|&s| text_width(p, &group(counts[s] as u64).resolve(), &font(12.0)) + sc(22.0))
        .collect();
    let more_w = text_width(p, "+16", &font(12.0)) + sc(16.0);
    // The buttons never reach the fold button and the close button.
    let lay = chips::layout(&full_w, &compact_w, sc(4.0), more_w, right - x0);
    let x = x0 + lay.end;
    let mut toggled = None;
    for (k, (off, w)) in lay.chips.iter().enumerate() {
        let s = slots[k];
        let label = &labels[k];
        let chip = Rect::from_min_size(
            pos2(x0 + off, row1.min.y + sc(4.0)),
            vec2(*w, sc(BAR_ROW_H) - sc(8.0)),
        );
        let shown = !v.level_hidden(s);
        let state = if shown {
            t::log::tip_level_shown()
        } else {
            t::log::tip_level_hidden()
        };
        let resp = ui
            .interact(chip, Id::unique(("log-level", block, s)), Sense::CLICK)
            .on_hover_t(&if lay.form == chips::Form::Compact {
                t::log::tip_level_compact(names[k].clone(), state)
            } else {
                state
            });
        let c = rules.slot_color(s);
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
        let text = match lay.form {
            chips::Form::Full => label.clone(),
            chips::Form::Compact => group(counts[s] as u64),
        };
        p.text_t(
            pos2(chip.min.x + sc(16.0), chip.center().y),
            Align2::LEFT_CENTER,
            &text,
            font(12.0),
            if shown { ui::TEXT.c() } else { ui::MUTED.c() },
        );
        if resp.clicked() {
            toggled = Some(s);
        }
    }
    // The levels that do not fit stay reachable: "+N" opens a menu with them. A hidden one among them is noticed:
    // the button gets the accent colour (without the button: a dot on the fold button).
    let left_out = &slots[lay.visible()..];
    let hidden_cut = left_out.iter().any(|&s| v.level_hidden(s));
    if let Some((off, w)) = lay.more {
        let chip = Rect::from_min_size(
            pos2(x0 + off, row1.min.y + sc(4.0)),
            vec2(w, sc(BAR_ROW_H) - sc(8.0)),
        );
        let resp = ui
            .interact(chip, Id::unique(("log-level-more", block)), Sense::CLICK)
            .on_hover_t(t::log::tip_levels_more(left_out.len()));
        if resp.hovered() {
            p.rect_filled(chip, style::round(style::RADIUS_SM), ui::HOVER.c());
        }
        let c = if hidden_cut {
            ui::ACCENT.c()
        } else {
            ui::LINE.c()
        };
        p.rect_stroke(
            chip,
            style::round(style::RADIUS_SM),
            Stroke::new(1.0, c),
            StrokeKind::Inside,
        );
        p.text_t(
            chip.center(),
            Align2::CENTER_CENTER,
            Text::data(format!("+{}", left_out.len())),
            font(12.0),
            if hidden_cut {
                ui::ACCENT.c()
            } else {
                ui::TEXT.c()
            },
        );
        if resp.clicked() {
            let rows = left_out
                .iter()
                .map(|&s| {
                    let k = slots.iter().position(|x| *x == s).unwrap_or(0);
                    LogView::row(
                        labels[k].clone(),
                        if v.level_hidden(s) {
                            "eye-slash"
                        } else {
                            "eye"
                        },
                        block,
                        super::item::LEVEL_BASE + s as u32,
                        Text::data(""),
                    )
                })
                .collect();
            host.act(ViewAction::Menu {
                rows,
                at: Rect::from_min_size(chip.left_bottom(), Vec2::ZERO),
            });
        }
    }
    let hidden_cut = hidden_cut && lay.more.is_none();
    // Folded: what the hidden fields filter and find. It gets the room the chips leave; the
    // count only stays where it fits next to a readable summary.
    let count_w = text_width(p, &count.resolve(), &font(12.0));
    let mut summary_right = right;
    let mut show_count = right - count_w >= x + sc(4.0);
    let mut summary_drawn = false;
    let mut dot = None;
    if v.folded {
        let parts = v.fold_parts();
        if !parts.is_empty() {
            if show_count && right - count_w - sc(12.0) - x < sc(MIN_SUMMARY_W) {
                show_count = false;
            }
            if show_count {
                summary_right = right - count_w - sc(12.0);
            }
            let full = parts
                .iter()
                .map(|t| t.resolve())
                .collect::<Vec<_>>()
                .join("  ·  ");
            let area = Rect::from_min_max(
                pos2(x + sc(6.0), row1.min.y + sc(3.0)),
                pos2(summary_right, row1.max.y - sc(3.0)),
            );
            if area.width() >= sc(30.0) {
                let measure = |s: &str| text_width(p, s, &font(12.0));
                let shown = crate::view::status::ellipsize(&full, area.width(), &measure);
                let bad = v.field_error().map(str::to_owned);
                let tip = match &bad {
                    Some(e) => t::log::tip_bad_regex(e.as_str()),
                    None => t::log::tip_fold_summary(Text::data(full.as_str())),
                };
                let resp = ui
                    .interact(
                        area,
                        Id::unique(("log-filter-summary", block)),
                        Sense::CLICK,
                    )
                    .on_hover_t(&tip);
                if resp.hovered() {
                    p.rect_filled(area, style::round(style::RADIUS_SM), ui::HOVER.c());
                }
                p.text_t(
                    pos2(area.min.x + sc(4.0), cy),
                    Align2::LEFT_CENTER,
                    Text::data(shown.as_str()),
                    font(12.0),
                    if bad.is_some() {
                        ui::ERROR.c()
                    } else {
                        ui::TEXT.c()
                    },
                );
                summary_drawn = true;
                if resp.clicked() {
                    v.set_folded(false);
                    return;
                }
            }
        }
        // Too narrow for the summary: a dot on the button says that fields work (red: a bad
        // regular expression).
        if !summary_drawn && (v.field_error().is_some() || !v.fold_parts().is_empty()) {
            dot = Some(if v.field_error().is_some() {
                ui::ERROR.c()
            } else {
                ui::ACCENT.c()
            });
        }
    }
    if dot.is_none() && hidden_cut {
        dot = Some(ui::ACCENT.c());
    }
    if let Some(c) = dot {
        p.circle_filled(pos2(fold.max.x - sc(3.0), fold.min.y + sc(3.0)), sc(3.5), c);
    }
    if show_count {
        p.text_t(
            pos2(right, cy),
            Align2::RIGHT_CENTER,
            &count,
            font(12.0),
            ui::DIM.c(),
        );
    }
    if let Some(s) = toggled {
        v.toggle_level(s);
    }
    if v.folded {
        return;
    }

    // ----- rows 2...: show / hide, search / arrows / context (wrapping in narrow blocks)
    let plan = bar_plan(p, r.width());
    let e_show = v.errors.show.clone();
    let e_hide = v.errors.hide.clone();
    let e_search = v.search_error.clone();
    for (n, row) in plan.iter().enumerate() {
        let top = r.min.y + sc(BAR_ROW_H) * (n + 1) as f32;
        let x0 = r.min.x + sc(8.0);
        for placed in row {
            let cell = Rect::from_min_size(pos2(x0 + placed.x, top), vec2(placed.w, sc(BAR_ROW_H)));
            match placed.item {
                Item::Show => {
                    if pattern_field(
                        v,
                        ui,
                        p,
                        cell,
                        Field::Show,
                        &t::log::label_show(),
                        &t::log::hint_show(),
                        e_show.as_deref(),
                        active,
                        block,
                    ) {
                        v.apply_filter();
                    }
                }
                Item::Hide => {
                    if pattern_field(
                        v,
                        ui,
                        p,
                        cell,
                        Field::Hide,
                        &t::log::label_hide(),
                        &t::log::hint_hide(),
                        e_hide.as_deref(),
                        active,
                        block,
                    ) {
                        v.apply_filter();
                    }
                }
                Item::Search => {
                    if pattern_field(
                        v,
                        ui,
                        p,
                        cell,
                        Field::Search,
                        &t::log::label_search(),
                        &t::log::hint_search(),
                        e_search.as_deref(),
                        active,
                        block,
                    ) {
                        v.field_changed(Field::Search);
                    }
                }
                Item::Arrows => {
                    // The note "not found" gets what lies up to the next item of the row.
                    let end = row
                        .iter()
                        .find(|o| o.x > placed.x)
                        .map_or(r.width() - sc(16.0), |o| o.x - sc(6.0));
                    find_arrows(v, ui, p, cell, x0 + end, block);
                }
                Item::Context => context_stepper(v, ui, p, cell, block),
            }
        }
    }
}

/// The rows of the open filter bar below the level line for a bar of width `width`.
fn bar_plan(p: &egui::Painter, width: f32) -> Vec<Vec<rows::Placed>> {
    let label = |t: &Text| text_width(p, &t.resolve(), &font(12.0)) + sc(8.0);
    let sizes = rows::Sizes {
        labels: [
            label(&t::log::label_show()),
            label(&t::log::label_hide()),
            label(&t::log::label_search()),
        ],
        toggles: sc(50.0),
        min_field: sc(80.0),
        arrows: sc(44.0),
        context: text_width(p, &t::log::context().resolve(), &font(12.0)) + sc(6.0 + 64.0),
        gap: sc(10.0),
    };
    rows::plan((width - sc(16.0)).max(0.0), &sizes)
}

/// The buttons for the previous / next hit in `cell` and, behind them up to `note_end` (x), the note that
/// nothing was found.
fn find_arrows(
    v: &mut LogView,
    ui: &egui::Ui,
    p: &egui::Painter,
    cell: Rect,
    note_end: f32,
    block: tangram_layout::BlockId,
) {
    let cy = cell.center().y;
    let up = Rect::from_center_size(pos2(cell.min.x + sc(10.0), cy), vec2(sc(20.0), sc(20.0)));
    let down = Rect::from_center_size(pos2(cell.min.x + sc(32.0), cy), vec2(sc(20.0), sc(20.0)));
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
    let x = cell.min.x + sc(50.0);
    if v.not_found && note_end > x {
        let clip = Rect::from_min_max(pos2(x, cell.min.y), pos2(note_end, cell.max.y));
        p.with_clip_rect(clip.intersect(p.clip_rect())).text_t(
            pos2(x, cy),
            Align2::LEFT_CENTER,
            t::log::no_hit(),
            font(12.0),
            ui::WARN.c(),
        );
    }
}

/// The context stepper (label, minus, number, plus) at the right edge of `cell`.
fn context_stepper(
    v: &mut LogView,
    ui: &egui::Ui,
    p: &egui::Painter,
    cell: Rect,
    block: tangram_layout::BlockId,
) {
    let cy3 = cell.center().y;
    let plus = Rect::from_center_size(pos2(cell.max.x - sc(10.0), cy3), vec2(sc(20.0), sc(20.0)));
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
    let mut wheel = 0.0;
    let mut hwheel = 0.0;
    let d = crate::inputs::view_wheel(ui, list);
    if d != egui::Vec2::ZERO {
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
                let c = v.rules.slot_color(s);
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
                    ui::muted_on(selected),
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
