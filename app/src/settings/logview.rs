//! Section "Log view": which files open as a log, and the highlighting rules
//! (`logview.toml`): add, edit with a preview on a sample line, reorder, delete, reset to the
//! factory rules. Every change is saved at once with `save_log_view`; open log blocks follow
//! live.

use std::time::{Duration, Instant};

use eframe::egui::{self, text::LayoutJob};
use tangram_config::{
    Config, LOG_COLORS, LogLevelDef, LogOpenPattern, LogRule, LogViewConfig, MAX_CUSTOM_LEVELS,
    default_log_patterns, default_log_rules, insert_level_rule, level_words_rule, new_level_id,
    parse_hex_color, save_log_view,
};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::{ResponseText, UiText, rich};

use super::sidebar::move_item;
use super::{Cx, Effect, SearchItem, SectionId, widgets};
use crate::view::log::rules::{LogColor, RuleSet};

const ROW: &str = "log_view";
/// How long a just saved configuration is shown before the reloaded one is trusted again.
const PENDING_FOR: Duration = Duration::from_secs(3);

/// A rule being edited (`new`: not in the list yet).
struct Edit {
    index: usize,
    rule: LogRule,
    new: bool,
    /// The name the rule had when the form opened (the stored one: factory rules keep their
    /// English name unless the user types another).
    stored_name: String,
}

/// A level of the user being edited (`id`: `None` for a new one).
struct LevelEdit {
    id: Option<String>,
    name: String,
    color: String,
    /// The words that make a rule for the level (a new level only).
    words: String,
}

#[derive(Default)]
pub(crate) struct State {
    level_edit: Option<LevelEdit>,
    confirm_delete_level: Option<String>,
    pending: Option<(LogViewConfig, Instant)>,
    edit: Option<Edit>,
    /// The pattern list as text while it is being edited.
    patterns: Option<String>,
    /// The sample line as typed; `None`: the sample of the current language.
    sample: Option<String>,
    confirm_reset: bool,
    confirm_delete: Option<usize>,
}

fn current(state: &mut State, config: &Config) -> LogViewConfig {
    match &state.pending {
        Some((c, at)) if at.elapsed() < PENDING_FOR && *c != config.log_view => c.clone(),
        _ => {
            state.pending = None;
            config.log_view.clone()
        }
    }
}

fn save(cx: &mut Cx<'_>, state: &mut State, cfg: LogViewConfig) -> bool {
    match save_log_view(cx.paths(), &cfg) {
        Ok(()) => {
            cx.clear_error(ROW);
            state.pending = Some((cfg, Instant::now()));
            cx.effects.push(Effect::Changed);
            true
        }
        Err(e) => {
            cx.set_error(ROW, super::issue_text(&e));
            false
        }
    }
}

/// The pattern list as text for the edit field: one pattern per line, `from N MB` (German: `ab N MB`)
/// for a minimum size. The word follows the language; [`parse_patterns`] reads both.
pub(crate) fn patterns_text(p: &[LogOpenPattern]) -> String {
    p.iter()
        .map(|p| {
            if p.min_size_mb > 0 {
                t::settings_logview::pattern_min_size(p.min_size_mb, Text::data(p.pattern.as_str()))
                    .resolve()
            } else {
                p.pattern.clone()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The words that introduce a minimum size in [`patterns_text`] (all languages).
const MIN_SIZE_WORDS: [&str; 2] = [" ab ", " from "];

/// Parses [`patterns_text`] (the minimum-size word of any language). Empty lines are skipped.
pub(crate) fn parse_patterns(text: &str) -> Vec<LogOpenPattern> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let lower = l.to_lowercase();
            // The last of the words wins (a pattern may contain one of them).
            let found = MIN_SIZE_WORDS
                .iter()
                .filter_map(|w| lower.rfind(w).map(|i| (i, w.len())))
                .max_by_key(|(i, _)| *i);
            if let Some((i, len)) = found {
                let rest = lower[i + len..].trim().trim_end_matches("mb").trim();
                if let Ok(mb) = rest.parse::<u64>() {
                    return LogOpenPattern::new(l[..i].trim(), mb);
                }
            }
            LogOpenPattern::new(l, 0)
        })
        .collect()
}

/// A line of text laid out with the colours of `rules` (preview).
fn preview_job(rules: &RuleSet, text: &str) -> LayoutJob {
    let mono = egui::FontId::monospace(13.0);
    let bold = egui::FontId::new(13.0, egui::FontFamily::Name(crate::fonts::MONO_BOLD.into()));
    let st = rules.style(text);
    let base_color = st
        .line
        .map_or(crate::view::ui::TEXT.c(), |s| s.color.color());
    let base_bold = st.line.is_some_and(|s| s.bold);
    let mut job = LayoutJob::default();
    let mut at = 0;
    let part = |job: &mut LayoutJob, a: usize, b: usize, color, bold_on: bool| {
        if a < b {
            tangram_i18n_egui::append_data(
                job,
                &text[a..b],
                0.0,
                egui::TextFormat {
                    font_id: if bold_on { bold.clone() } else { mono.clone() },
                    color,
                    ..Default::default()
                },
            );
        }
    };
    for s in &st.spans {
        part(&mut job, at, s.range.start, base_color, base_bold);
        part(
            &mut job,
            s.range.start,
            s.range.end,
            s.style.color.color(),
            s.style.bold || base_bold,
        );
        at = s.range.end;
    }
    part(&mut job, at, text.len(), base_color, base_bold);
    job
}

fn color_label(c: &str) -> Text {
    tangram_config::log_color_label(c)
        .unwrap_or_else(|| t::settings_logview::color_custom(Text::data(c)))
}

/// The sample line: what the user typed, else the sample of the current language.
fn sample_text(state: &State) -> String {
    state
        .sample
        .clone()
        .unwrap_or_else(|| t::settings_logview::sample_line().resolve())
}

/// The name of the rule `stored` as the form shows it (factory names in the current language).
fn shown_rule_name(stored: &str) -> String {
    LogRule::new(stored, "").display_name().resolve()
}

/// The colour of a rule or level: swatch, palette list, and the picker for a custom colour.
fn color_field(ui: &mut egui::Ui, id: &str, color: &mut String) {
    ui.horizontal(|ui| {
        swatch(ui, color);
        let mut options: Vec<(String, Text)> = LOG_COLORS
            .iter()
            .map(|k| {
                let label = tangram_config::log_color_label(k).unwrap_or_else(|| Text::data(""));
                ((*k).to_owned(), label)
            })
            .collect();
        if parse_hex_color(color).is_none() {
            options.push(("#4FA3FF".to_owned(), t::settings_logview::custom_color()));
        }
        let text = color_label(color);
        crate::inputs::select(ui, id, None, color, &options, Some(text));
        if let Some(rgb) = parse_hex_color(color) {
            let mut rgb = rgb;
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                *color = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
            }
        }
    });
}

/// A rule never keeps a level the list does not have.
fn drop_unknown_level(rule: &mut LogRule, levels: &[LogLevelDef]) {
    if rule
        .level
        .as_ref()
        .is_some_and(|id| levels.iter().all(|l| &l.id != id))
    {
        rule.level = None;
    }
}

/// The name of the level `id` for the user (an id no level has: the id itself).
fn level_label(levels: &[LogLevelDef], id: &str) -> Text {
    levels
        .iter()
        .find(|l| l.id == id)
        .map_or_else(|| Text::data(id), LogLevelDef::label)
}

fn swatch(ui: &mut egui::Ui, color: &str) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(r, 3.0, LogColor::parse(color).color());
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    let cfg = current(state, cx.config);
    if let Some(e) = cx.error(ROW) {
        let e = e.clone();
        widgets::error_line(ui, &e);
    }

    // ----- file patterns
    widgets::sub_title(ui, &t::settings_logview::open_as_log());
    widgets::description(ui, &t::settings_logview::open_intro());
    ui.add_space(4.0);
    widgets::row_frame(ui, |ui| {
        let mut text = state
            .patterns
            .clone()
            .unwrap_or_else(|| patterns_text(&cfg.open));
        let resp = ui.add(crate::inputs::Field::auto(
            egui::TextEdit::multiline(&mut text)
                .font(egui::TextStyle::Monospace)
                .desired_rows(4)
                .desired_width(widgets::fit(ui, widgets::WIDE_W + 60.0)),
        ));
        if resp.changed() || resp.has_focus() {
            state.patterns = Some(text.clone());
        }
        if resp.lost_focus() {
            state.patterns = None;
            let open = parse_patterns(&text);
            if open != cfg.open {
                save(
                    cx,
                    state,
                    LogViewConfig {
                        open,
                        ..cfg.clone()
                    },
                );
            }
        }
        ui.horizontal(|ui| {
            widgets::detail(ui, &t::settings_logview::open_file_note());
            if cfg.open != default_log_patterns()
                && ui
                    .small_button_t(t::settings_logview::restore_default())
                    .clicked()
            {
                state.patterns = None;
                save(
                    cx,
                    state,
                    LogViewConfig {
                        open: default_log_patterns(),
                        ..cfg.clone()
                    },
                );
            }
        });
    });

    levels_section(ui, cx, state, &cfg);

    // ----- rules
    widgets::sub_title(ui, &t::settings_logview::rules());
    widgets::description(ui, &t::settings_logview::rules_intro());
    ui.add_space(4.0);
    widgets::row_frame(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label_t(t::settings_logview::sample_label());
            // Not typed yet: the sample of the current language (it follows a change of the language).
            let mut sample = sample_text(state);
            let edit = ui.add(crate::inputs::Field::auto(
                egui::TextEdit::singleline(&mut sample)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            ));
            if edit.changed() {
                state.sample = Some(sample);
            }
        });
        let all = RuleSet::new(&cfg.rules);
        ui.add(tangram_i18n_egui::label_job(preview_job(&all, &sample_text(state))).wrap());
    });
    // (index, -1 up / 1 down / 0 edit / 2 delete / 3 toggle)
    let op: std::cell::Cell<Option<(usize, i8)>> = std::cell::Cell::new(None);
    let n = cfg.rules.len();
    for (i, r) in cfg.rules.iter().enumerate() {
        widgets::row_frame(ui, |ui| {
            let confirming = state.confirm_delete == Some(i);
            widgets::split_row(
                ui,
                560.0,
                |ui| {
                    ui.horizontal(|ui| {
                        let mut on = r.enabled;
                        if ui
                            .checkbox_t(&mut on, Text::data(""))
                            .on_hover_t(t::settings_logview::rule_on_off())
                            .changed()
                        {
                            op.set(Some((i, 3)));
                        }
                        swatch(ui, &r.color);
                        ui.vertical(|ui| {
                            ui.label_rich(widgets::item_title(&r.display_name()));
                            let mut d = r.pattern.clone();
                            if d.len() > 60 {
                                let mut k = 57;
                                while !d.is_char_boundary(k) {
                                    k -= 1;
                                }
                                d.truncate(k);
                                d.push_str(" …");
                            }
                            use t::settings_logview as s;
                            let mut flags = vec![if r.regex {
                                s::flag_regex()
                            } else {
                                s::flag_text()
                            }];
                            if r.case_sensitive {
                                flags.push(s::flag_case());
                            }
                            if r.bold {
                                flags.push(s::flag_bold());
                            }
                            if r.whole_line {
                                flags.push(s::flag_whole_line());
                            }
                            if let Some(id) = &r.level {
                                flags.push(s::flag_level(level_label(&cfg.levels, id)));
                            }
                            let flags = flags
                                .into_iter()
                                .reduce(t::settings::comma_join)
                                .unwrap_or_else(|| Text::data(""));
                            // The pattern is data.
                            widgets::detail(ui, &s::rule_detail(flags, Text::data(d)));
                            if let Some(p) = r.problem() {
                                widgets::warn_line(ui, &s::rule_disabled(p));
                            }
                        });
                    });
                },
                |ui| {
                    if confirming {
                        if ui.button_t(t::settings::cancel()).clicked() {
                            state.confirm_delete = None;
                        }
                        if ui.button_t(t::settings::yes_delete()).clicked() {
                            op.set(Some((i, 2)));
                            state.confirm_delete = None;
                        }
                        ui.label_rich(
                            rich(t::settings_logview::delete_rule()).color(crate::view::ui::WARN),
                        );
                        return;
                    }
                    if ui.button_t(t::settings::delete()).clicked() {
                        state.confirm_delete = Some(i);
                    }
                    if ui.button_t(t::settings::edit()).clicked() {
                        op.set(Some((i, 0)));
                    }
                    if ui
                        .add_enabled(i + 1 < n, tangram_i18n_egui::button(Text::data("▼")))
                        .clicked()
                    {
                        op.set(Some((i, 1)));
                    }
                    if ui
                        .add_enabled(i > 0, tangram_i18n_egui::button(Text::data("▲")))
                        .clicked()
                    {
                        op.set(Some((i, -1)));
                    }
                },
            );
        });
    }
    if cfg.rules.is_empty() {
        widgets::description(ui, &t::settings_logview::no_rules());
    }
    if let Some((i, what)) = op.get() {
        let mut c = cfg.clone();
        match what {
            -1 => {
                move_item(&mut c.rules, i, i.saturating_sub(1));
            }
            1 => {
                move_item(&mut c.rules, i, i + 1);
            }
            2 => {
                if i < c.rules.len() {
                    c.rules.remove(i);
                }
                state.edit = None;
            }
            3 => {
                if let Some(r) = c.rules.get_mut(i) {
                    r.enabled = !r.enabled;
                }
            }
            _ => {
                if let Some(r) = c.rules.get(i) {
                    // The name field shows the name in the current language (factory rules).
                    let mut rule = r.clone();
                    rule.name = r.display_name().resolve();
                    state.edit = Some(Edit {
                        index: i,
                        rule,
                        new: false,
                        stored_name: r.name.clone(),
                    });
                }
            }
        }
        if what != 0 {
            save(cx, state, c);
        }
    }
    edit_form(ui, cx, state, &cfg);
    footer(ui, cx, state, &cfg);
}

/// The list of levels (order of the buttons in the filter bar), the form for a new or edited one.
fn levels_section(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, cfg: &LogViewConfig) {
    use t::settings_logview as s;
    widgets::sub_title(ui, &s::levels());
    widgets::description(ui, &s::levels_intro());
    ui.add_space(4.0);
    // For the colours of the built-in levels (they are fixed ones of the design).
    let colors = RuleSet::with_levels(&[], &cfg.levels);
    // (index, -1 up / 1 down / 0 edit / 2 delete)
    let op: std::cell::Cell<Option<(usize, i8)>> = std::cell::Cell::new(None);
    let n = cfg.levels.len();
    for (i, l) in cfg.levels.iter().enumerate() {
        widgets::row_frame(ui, |ui| {
            let confirming = state.confirm_delete_level.as_deref() == Some(l.id.as_str());
            widgets::split_row(
                ui,
                560.0,
                |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 3.0, colors.slot_color(i));
                        ui.vertical(|ui| {
                            ui.label_rich(widgets::item_title(&l.label()));
                            let used = cfg.rules_with_level(&l.id);
                            if confirming {
                                // The question has its own line (it is long: no room beside the buttons).
                                let text = match used {
                                    0 => s::delete_level(),
                                    k => s::delete_level_rules(k),
                                };
                                widgets::warn_line(ui, &text);
                                return;
                            }
                            let detail = if l.is_builtin() {
                                s::level_builtin()
                            } else if used == 0 {
                                s::level_unused()
                            } else {
                                s::level_rules(used)
                            };
                            widgets::detail(ui, &detail);
                        });
                    });
                },
                |ui| {
                    if confirming {
                        if ui.button_t(t::settings::cancel()).clicked() {
                            state.confirm_delete_level = None;
                        }
                        if ui.button_t(t::settings::yes_delete()).clicked() {
                            op.set(Some((i, 2)));
                            state.confirm_delete_level = None;
                        }
                        return;
                    }
                    if !l.is_builtin() {
                        if ui.button_t(t::settings::delete()).clicked() {
                            state.confirm_delete_level = Some(l.id.clone());
                        }
                        if ui.button_t(t::settings::edit()).clicked() {
                            op.set(Some((i, 0)));
                        }
                    }
                    if ui
                        .add_enabled(i + 1 < n, tangram_i18n_egui::button(Text::data("▼")))
                        .clicked()
                    {
                        op.set(Some((i, 1)));
                    }
                    if ui
                        .add_enabled(i > 0, tangram_i18n_egui::button(Text::data("▲")))
                        .clicked()
                    {
                        op.set(Some((i, -1)));
                    }
                },
            );
        });
    }
    if let Some((i, what)) = op.get() {
        let mut c = cfg.clone();
        match what {
            -1 => {
                move_item(&mut c.levels, i, i.saturating_sub(1));
            }
            1 => {
                move_item(&mut c.levels, i, i + 1);
            }
            2 => {
                if let Some(id) = c.levels.get(i).map(|l| l.id.clone()) {
                    c.remove_level(&id);
                }
                state.level_edit = None;
            }
            _ => {
                if let Some(l) = c.levels.get(i).filter(|l| !l.is_builtin()) {
                    state.level_edit = Some(LevelEdit {
                        id: Some(l.id.clone()),
                        name: l.name.clone(),
                        color: l.color.clone(),
                        words: String::new(),
                    });
                }
            }
        }
        if what != 0 {
            save(cx, state, c);
        }
    }
    level_form(ui, cx, state, cfg);
    let own = cfg.levels.iter().filter(|l| !l.is_builtin()).count();
    widgets::row_frame(ui, |ui| {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    own < MAX_CUSTOM_LEVELS,
                    tangram_i18n_egui::button(s::new_level()),
                )
                .clicked()
            {
                state.level_edit = Some(LevelEdit {
                    id: None,
                    name: String::new(),
                    color: "accent".to_owned(),
                    words: String::new(),
                });
            }
            if own >= MAX_CUSTOM_LEVELS {
                widgets::detail(ui, &s::too_many_levels(MAX_CUSTOM_LEVELS));
            } else {
                widgets::detail(ui, &s::level_file_note());
            }
        });
    });
}

fn level_form(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, cfg: &LogViewConfig) {
    use t::settings_logview as s;
    let Some(edit) = state.level_edit.as_mut() else {
        return;
    };
    let mut done = None;
    widgets::row_frame(ui, |ui| {
        let title = match &edit.id {
            None => s::new_level(),
            Some(_) => s::edit_level(Text::data(edit.name.as_str())),
        };
        ui.label_rich(widgets::item_title(&title));
        ui.add_space(4.0);
        egui::Grid::new("log-level-form")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label_t(s::field_name());
                ui.add(crate::inputs::Field::auto(
                    egui::TextEdit::singleline(&mut edit.name)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W)),
                ));
                ui.end_row();

                ui.label_t(s::field_color());
                color_field(ui, "log-level-color", &mut edit.color);
                ui.end_row();

                if edit.id.is_none() {
                    ui.label_t(s::field_words());
                    ui.add(crate::inputs::Field::auto(
                        egui::TextEdit::singleline(&mut edit.words)
                            .desired_width(widgets::fit(ui, widgets::WIDE_W + 160.0)),
                    ));
                    ui.end_row();
                }
            });
        if edit.id.is_none() {
            widgets::detail(ui, &s::words_hint());
        }
        let problem = cfg
            .level_name_problem(&edit.name, edit.id.as_deref())
            .or_else(|| {
                level_words_rule(
                    &LogLevelDef::custom("", edit.name.trim(), &edit.color),
                    &edit.words,
                )
                .and_then(|r| r.problem())
            });
        if let Some(p) = &problem {
            widgets::warn_line(ui, p);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(problem.is_none(), tangram_i18n_egui::button(s::apply()))
                .clicked()
            {
                done = Some(true);
            }
            if ui.button_t(t::settings::cancel()).clicked() {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            if let Some(edit) = state.level_edit.take() {
                let mut c = cfg.clone();
                let name = edit.name.trim().to_owned();
                match &edit.id {
                    Some(id) => {
                        if let Some(l) = c.levels.iter_mut().find(|l| &l.id == id) {
                            l.name = name;
                            l.color = edit.color;
                        }
                    }
                    None => {
                        let def = LogLevelDef::custom(new_level_id(&c.levels), name, edit.color);
                        // The rule goes before the rules that set a level, so that it wins against them.
                        if let Some(rule) = level_words_rule(&def, &edit.words) {
                            insert_level_rule(&mut c.rules, rule);
                        }
                        c.levels.push(def);
                    }
                }
                save(cx, state, c);
            }
        }
        Some(false) => state.level_edit = None,
        None => {}
    }
}

fn edit_form(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, cfg: &LogViewConfig) {
    let sample = sample_text(state);
    let Some(edit) = state.edit.as_mut() else {
        return;
    };
    let mut done = None;
    widgets::row_frame(ui, |ui| {
        let title = if edit.new {
            t::settings_logview::new_rule()
        } else {
            t::settings_logview::edit_rule(Text::data(edit.rule.name.as_str()))
        };
        ui.label_rich(widgets::item_title(&title));
        ui.add_space(4.0);
        let r = &mut edit.rule;
        egui::Grid::new("log-rule-form")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label_t(t::settings_logview::field_name());
                ui.add(crate::inputs::Field::auto(
                    egui::TextEdit::singleline(&mut r.name)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W)),
                ));
                ui.end_row();

                ui.label_t(t::settings_logview::field_pattern());
                ui.add(crate::inputs::Field::auto(
                    egui::TextEdit::singleline(&mut r.pattern)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W + 160.0)),
                ));
                ui.end_row();

                ui.label_t(Text::data(""));
                ui.horizontal(|ui| {
                    ui.checkbox_t(&mut r.regex, t::settings_logview::regex());
                    ui.checkbox_t(&mut r.case_sensitive, t::settings_logview::match_case());
                });
                ui.end_row();

                ui.label_t(t::settings_logview::field_color());
                color_field(ui, "log-rule-color", &mut r.color);
                ui.end_row();

                ui.label_t(Text::data(""));
                ui.horizontal(|ui| {
                    ui.checkbox_t(&mut r.bold, t::settings_logview::bold());
                    ui.checkbox_t(&mut r.whole_line, t::settings_logview::whole_line());
                    ui.checkbox_t(&mut r.enabled, t::settings_logview::enabled());
                });
                ui.end_row();

                ui.label_t(t::settings_logview::field_level());
                let text = r
                    .level
                    .as_ref()
                    .map_or_else(t::settings_logview::no_level, |id| {
                        level_label(&cfg.levels, id)
                    });
                let options: Vec<(Option<String>, Text)> =
                    std::iter::once((None, t::settings_logview::no_level()))
                        .chain(cfg.levels.iter().map(|l| (Some(l.id.clone()), l.label())))
                        .collect();
                crate::inputs::select(
                    ui,
                    "log-rule-level",
                    None,
                    &mut r.level,
                    &options,
                    Some(text),
                );
                ui.end_row();

                ui.label_t(t::settings_logview::field_preview());
                let one = RuleSet::new(&[LogRule {
                    enabled: true,
                    ..r.clone()
                }]);
                ui.add(tangram_i18n_egui::label_job(preview_job(&one, &sample)).wrap());
                ui.end_row();
            });
        let problem = if r.name.trim().is_empty() {
            Some(t::settings_logview::name_empty())
        } else {
            r.problem()
        };
        if let Some(p) = &problem {
            widgets::warn_line(ui, p);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    problem.is_none(),
                    tangram_i18n_egui::button(t::settings_logview::apply()),
                )
                .clicked()
            {
                done = Some(true);
            }
            if ui.button_t(t::settings::cancel()).clicked() {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            if let Some(mut edit) = state.edit.take() {
                edit.rule.name = edit.rule.name.trim().to_owned();
                // A factory rule whose name was not changed keeps its stored (English) name.
                if !edit.new && shown_rule_name(&edit.stored_name) == edit.rule.name {
                    edit.rule.name = edit.stored_name.clone();
                }
                let mut c = cfg.clone();
                // The level may have been deleted while the form was open.
                drop_unknown_level(&mut edit.rule, &c.levels);
                if edit.new {
                    c.rules.push(edit.rule);
                } else if let Some(slot) = c.rules.get_mut(edit.index) {
                    *slot = edit.rule;
                }
                save(cx, state, c);
            }
        }
        Some(false) => state.edit = None,
        None => {}
    }
}

fn footer(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, cfg: &LogViewConfig) {
    widgets::row_frame(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.button_t(t::settings_logview::new_rule()).clicked() {
                // The suggested name is a value the user edits: the text of the moment.
                let name = t::settings_logview::new_rule_name().resolve();
                state.edit = Some(Edit {
                    index: cfg.rules.len(),
                    rule: LogRule::new(&name, ""),
                    new: true,
                    stored_name: name,
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if state.confirm_reset {
                    if ui.button_t(t::settings::cancel()).clicked() {
                        state.confirm_reset = false;
                    }
                    if ui.button_t(t::settings_logview::yes_reset()).clicked() {
                        state.confirm_reset = false;
                        state.edit = None;
                        save(
                            cx,
                            state,
                            LogViewConfig {
                                rules: default_log_rules(),
                                ..cfg.clone()
                            },
                        );
                    }
                    ui.label_rich(
                        rich(t::settings_logview::rules_lost()).color(crate::view::ui::WARN),
                    );
                } else if ui
                    .add_enabled(
                        cfg.rules != default_log_rules(),
                        tangram_i18n_egui::button(t::settings_logview::reset_factory()),
                    )
                    .clicked()
                {
                    state.confirm_reset = true;
                }
            });
        });
    });
}

pub(crate) fn search_items(_config: &Config) -> Vec<SearchItem> {
    vec![
        SearchItem::link(
            SectionId::LogView,
            t::settings_logview::open_as_log(),
            t::settings_logview::search_open(),
            "logview.toml",
        ),
        SearchItem::link(
            SectionId::LogView,
            t::settings_logview::levels(),
            t::settings_logview::search_levels(),
            "logview.toml",
        ),
        SearchItem::link(
            SectionId::LogView,
            t::settings_logview::rules(),
            t::settings_logview::search_rules(),
            "logview.toml",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::{Lang, with_language};

    #[test]
    fn pattern_text_round_trip() {
        let p = default_log_patterns();
        let de = with_language(Lang::De, || patterns_text(&p));
        assert!(de.contains("*.txt ab 10 MB"), "{de}");
        let en = with_language(Lang::En, || patterns_text(&p));
        assert!(en.contains("*.txt from 10 MB"), "{en}");
        // either language reads either text
        assert_eq!(parse_patterns(&de), p);
        assert_eq!(parse_patterns(&en), p);
        assert_eq!(
            parse_patterns("  *.a  \n\n*.b AB 5mb\n*.c ab x MB\n*.d From 7 MB"),
            vec![
                LogOpenPattern::new("*.a", 0),
                LogOpenPattern::new("*.b", 5),
                LogOpenPattern::new("*.c ab x MB", 0),
                LogOpenPattern::new("*.d", 7),
            ]
        );
    }

    #[test]
    fn factory_rule_names_follow_the_language_and_are_stored_in_english() {
        let rules = default_log_rules();
        let first = &rules[0];
        let stored = first.name.clone();
        let de = with_language(Lang::De, || shown_rule_name(&stored));
        let en = with_language(Lang::En, || shown_rule_name(&stored));
        assert_eq!(en, stored);
        assert_ne!(de, en, "the German name differs");
        // the German name read back is recognized as the same factory rule
        assert_eq!(with_language(Lang::En, || shown_rule_name(&de)), en, "{de}");
    }

    #[test]
    fn a_rule_form_cannot_keep_a_deleted_level() {
        let levels = tangram_config::default_log_levels();
        let mut r = LogRule::new("x", "x");
        r.level = Some("c7".into());
        drop_unknown_level(&mut r, &levels);
        assert_eq!(r.level, None);
        r.level = Some("info".into());
        drop_unknown_level(&mut r, &levels);
        assert_eq!(r.level.as_deref(), Some("info"));
    }

    #[test]
    fn the_sample_line_follows_the_language_until_typed() {
        let mut s = State::default();
        let en = with_language(Lang::En, || sample_text(&s));
        let de = with_language(Lang::De, || sample_text(&s));
        assert_ne!(en, de);
        s.sample = Some("mine".into());
        assert_eq!(with_language(Lang::De, || sample_text(&s)), "mine");
    }
}
