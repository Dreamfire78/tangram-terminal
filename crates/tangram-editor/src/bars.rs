//! Find / replace bar, "go to line" bar and status bar of the editor (egui widgets).

use eframe::egui::{
    self, Align, Event, Id, Key, Layout, Rect, TextEdit, Ui, UiBuilder,
    text::{CCursor, CCursorRange},
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText, hint_text, label_styled};

use crate::editor::{Editor, EditorEvent};
use crate::highlight::{SyntaxChoice, syntax_names};
use crate::indent::IndentUnit;
use crate::style::EditorStyle;
use crate::text::{Encoding, LineEnding};

/// Width of the find and replace fields in a wide block.
const FIELD_W: f32 = 220.0;
/// Narrow block: width kept free for the buttons beside a field (case, regex, arrows, close and
/// the spacing between them); the field gets the rest.
const NARROW_FIELD_RESERVE: f32 = 230.0;
/// Below this width of the block the find bar needs a second row (count and "Replace" toggle).
const FIND_WIDE_MIN: f32 = 700.0;

/// Whether the find bar of a block `width` wide is laid out in the narrow form.
pub(crate) fn find_bar_is_narrow(width: f32) -> bool {
    width < FIND_WIDE_MIN
}

/// Rows of the find bar: the find row, in a narrow block the row of count and "Replace" toggle,
/// and the replace row while it is open.
pub(crate) fn find_bar_rows(width: f32, replace: bool) -> u32 {
    1 + u32::from(find_bar_is_narrow(width)) + u32::from(replace)
}

/// A switch of the find bar: normal text colour like the switches of the terminal search bar
/// (egui's selectable label would use the dark text of the light buttons and look disabled),
/// the selection colour behind it while it is on.
fn toggle_button(ui: &mut Ui, style: &EditorStyle, on: bool, label: Text) -> egui::Response {
    let fill = if on {
        ui.visuals().selection.bg_fill
    } else {
        egui::Color32::TRANSPARENT
    };
    let text = style.text;
    ui.add(
        tangram_i18n_egui::button_styled(label, |r| r.color(text))
            .fill(fill)
            .stroke(egui::Stroke::NONE),
    )
}

impl Editor {
    fn field_id(&self, name: &str) -> Id {
        self.id.with(name)
    }

    /// A text field of a bar has the keyboard focus.
    fn bar_field_focused(&self, ctx: &egui::Context) -> bool {
        let ids = [
            self.field_id("find-field"),
            self.field_id("replace-field"),
            self.field_id("goto-field"),
        ];
        ctx.memory(|m| m.focused().is_some_and(|f| ids.contains(&f)))
    }

    /// Makes AltGr characters and the clipboard keys work in the bars' text fields: the host
    /// may turn off egui's clipboard shortcuts (the terminal needs Ctrl+C/V), and egui drops
    /// text typed with Ctrl+Alt.
    fn prepare_field_input(&mut self, ctx: &egui::Context) {
        let wants_paste = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(e, Event::Key { key: Key::V, pressed: true, modifiers, .. }
                    if modifiers.command_only())
            })
        });
        let paste = if wants_paste {
            self.get_clipboard()
        } else {
            None
        };
        ctx.input_mut(|i| {
            let mut out = Vec::with_capacity(i.events.len());
            for ev in i.events.drain(..) {
                if let Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    modifiers,
                    ..
                } = &ev
                {
                    if modifiers.ctrl
                        && modifiers.alt
                        && let Some(c) = crate::altgr::ctrl_alt_char(*physical_key, modifiers.shift)
                    {
                        out.push(Event::Text(c.to_string()));
                        continue;
                    }
                    if modifiers.command_only() {
                        match key {
                            Key::C => out.push(Event::Copy),
                            Key::X => out.push(Event::Cut),
                            Key::V => {
                                if let Some(t) = &paste {
                                    out.push(Event::Paste(
                                        t.replace("\r\n", " ").replace('\n', " "),
                                    ));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                out.push(ev);
            }
            i.events = out;
        });
    }

    /// Text copied by a bar field goes to the system clipboard.
    fn take_field_copies(&mut self, ctx: &egui::Context) {
        let mut copied = Vec::new();
        ctx.output_mut(|o| {
            o.commands.retain(|c| match c {
                egui::OutputCommand::CopyText(t) => {
                    copied.push(t.clone());
                    false
                }
                _ => true,
            });
        });
        for t in copied {
            self.set_clipboard(Some(ctx), t);
        }
    }

    pub(crate) fn top_bar(&mut self, ui: &mut Ui, rect: Rect, style: &EditorStyle) {
        let ctx = ui.ctx().clone();
        // A host that draws the fields itself also does their clipboard and AltGr input.
        let field_focus = self.field_fn.is_none() && self.bar_field_focused(&ctx);
        if field_focus {
            self.prepare_field_input(&ctx);
        }
        ui.painter().rect_filled(rect, 0.0, style.bar_background);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(6.0, 4.0)))
                .layout(Layout::top_down(Align::Min)),
        );
        let narrow = find_bar_is_narrow(rect.width());
        if self.find.is_open() {
            self.find_bar(&mut child, style, narrow);
        } else if self.goto.is_some() {
            self.goto_bar(&mut child, style);
        }
        if field_focus {
            self.take_field_copies(&ctx);
        }
    }

    fn find_bar(&mut self, ui: &mut Ui, style: &EditorStyle, narrow: bool) {
        let find_id = self.field_id("find-field");
        let replace_id = self.field_id("replace-field");
        let (enter, shift, escape, f3) = ui.input(|i| {
            (
                i.key_pressed(Key::Enter),
                i.modifiers.shift,
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::F3),
            )
        });
        let mut close = false;
        let field_fn = self.field_fn;
        // Narrow block: the fields shrink to what the buttons leave, the match count and the
        // "Replace" toggle go to a row of their own, so that nothing covers anything.
        let field_w = if narrow {
            (ui.available_width() - NARROW_FIELD_RESERVE).clamp(60.0, FIELD_W)
        } else {
            FIELD_W
        };
        ui.horizontal(|ui| {
            let resp = add_field(
                field_fn,
                ui,
                find_id,
                hint_text(
                    TextEdit::singleline(&mut self.find.pattern).desired_width(field_w),
                    t::editor::find_hint(),
                ),
            );
            if std::mem::take(&mut self.find.focus_field) {
                resp.request_focus();
                select_all(ui.ctx(), find_id, &self.find.pattern);
            }
            if resp.changed() {
                self.find_changed();
            }
            let field_active = resp.has_focus() || resp.lost_focus();
            if field_active && enter {
                self.find_next(!shift);
                resp.request_focus();
            }
            if field_active && f3 {
                self.find_next(!shift);
            }
            if field_active && escape {
                close = true;
            }
            let case = toggle_button(
                ui,
                style,
                self.find.case_sensitive,
                t::editor::find_case_label(),
            )
            .on_hover_t(t::editor::find_case_tip());
            if case.clicked() {
                self.find.case_sensitive = !self.find.case_sensitive;
                self.find_changed();
            }
            let re = toggle_button(ui, style, self.find.use_regex, Text::data(".*"))
                .on_hover_t(t::editor::find_regex_tip());
            if re.clicked() {
                self.find.use_regex = !self.find.use_regex;
                self.find_changed();
            }
            if ui
                .button_t(Text::data("↑"))
                .on_hover_t(t::editor::find_prev_tip())
                .clicked()
            {
                self.find_next(false);
            }
            if ui
                .button_t(Text::data("↓"))
                .on_hover_t(t::editor::find_next_tip())
                .clicked()
            {
                self.find_next(true);
            }
            if !narrow {
                self.find_count_label(ui, style);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button_t(Text::data("×"))
                    .on_hover_t(t::editor::close_tip())
                    .clicked()
                {
                    close = true;
                }
                if !narrow {
                    self.replace_toggle(ui, style);
                }
            });
        });
        if narrow {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                // The toggle first (right), the count takes what is left (long messages wrap).
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.replace_toggle(ui, style);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        self.find_count_label(ui, style);
                    });
                });
            });
        }
        if self.find.replace && !self.is_read_only() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let resp = add_field(
                    field_fn,
                    ui,
                    replace_id,
                    hint_text(
                        TextEdit::singleline(&mut self.find.replacement).desired_width(field_w),
                        t::editor::replace_hint(),
                    ),
                );
                let field_active = resp.has_focus() || resp.lost_focus();
                if field_active && enter {
                    self.replace_current();
                    resp.request_focus();
                }
                if field_active && escape {
                    close = true;
                }
                if ui.button_t(t::editor::replace()).clicked() {
                    self.replace_current();
                }
                if ui.button_t(t::editor::replace_all()).clicked() {
                    self.replace_all();
                }
            });
        }
        if close {
            self.find.close();
            self.request_focus();
        }
    }

    /// The match count (or the error of the pattern) of the find bar.
    fn find_count_label(&self, ui: &mut Ui, style: &EditorStyle) {
        if let Some(err) = self.find.error() {
            // The message of the regular expression parser, shown as it is.
            ui.add(label_styled(Text::data(err), |r| r.color(style.error)));
        } else if !self.find.pattern.is_empty() {
            let text = match self.find.count() {
                Some(c) if c.capped => t::editor::count_capped(c.count),
                Some(c) if c.count == 0 => t::editor::count_none(),
                Some(c) => t::editor::count(c.count),
                None => Text::data("…"),
            };
            let color = if self.find.not_found {
                style.error
            } else {
                style.weak_text
            };
            ui.add(label_styled(text, |r| r.color(color)));
        }
    }

    /// The toggle that opens the replace row (not in a read-only buffer).
    fn replace_toggle(&mut self, ui: &mut Ui, style: &EditorStyle) {
        if self.is_read_only() {
            return;
        }
        let label = if self.find.replace {
            t::editor::replace_open()
        } else {
            t::editor::replace_closed()
        };
        if toggle_button(ui, style, self.find.replace, label).clicked() {
            self.find.replace = !self.find.replace;
        }
    }

    fn goto_bar(&mut self, ui: &mut Ui, style: &EditorStyle) {
        let id = self.field_id("goto-field");
        let n = self.len_lines();
        let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        let mut close = false;
        let mut target = None;
        let field_fn = self.field_fn;
        if let Some(g) = &mut self.goto {
            ui.horizontal(|ui| {
                ui.label_t(t::editor::goto_label());
                let resp = add_field(
                    field_fn,
                    ui,
                    id,
                    hint_text(
                        TextEdit::singleline(&mut g.input).desired_width(120.0),
                        Text::data(format!("1–{n}")),
                    ),
                );
                if std::mem::take(&mut g.focus) {
                    resp.request_focus();
                    select_all(ui.ctx(), id, &g.input);
                }
                if resp.changed() {
                    g.error = false;
                }
                let active = resp.has_focus() || resp.lost_focus();
                if active && enter {
                    match parse_goto(&g.input, n) {
                        Some(t) => target = Some(t),
                        None => {
                            g.error = true;
                            resp.request_focus();
                        }
                    }
                }
                if active && escape {
                    close = true;
                }
                if g.error {
                    ui.add(label_styled(t::editor::goto_error(n), |r| {
                        r.color(style.error)
                    }));
                } else {
                    ui.add(label_styled(t::editor::goto_help(), |r| {
                        r.color(style.weak_text)
                    }));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .button_t(Text::data("×"))
                        .on_hover_t(t::editor::close_tip())
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        }
        if let Some((line, col)) = target {
            self.goto_line(line);
            if col > 0 {
                let start = self.buf.rope.line_to_char(line);
                let len = crate::motion::line_len(&self.buf.rope, line);
                self.select(start + col.min(len)..start + col.min(len));
            }
            close = true;
        }
        if close {
            self.goto = None;
            self.request_focus();
        }
    }

    pub(crate) fn status_bar(&mut self, ui: &mut Ui, rect: Rect, style: &EditorStyle) {
        ui.painter().rect_filled(rect, 0.0, style.bar_background);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(8.0, 2.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut child;
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        let weak = style.weak_text;
        let (line, col) = self.cursor();
        let pos_text = t::editor::status_position(col + 1, line + 1);
        let sel = self.selection();
        let sel_text = t::editor::status_selected(sel.len());
        let zoom = (self.zoom() * 100.0).round();
        let zoom_text = t::editor::status_zoom(zoom);
        let enc = self.encoding();
        let le = self.line_ending();
        let le_label = if self.has_mixed_line_endings() {
            t::editor::status_mixed(le.label())
        } else {
            Text::data(le.label())
        };
        let unit = self.indent_unit();
        let (name, resolved) = self.hl.name();
        let name = name.map(str::to_owned);
        let label = match (&name, resolved) {
            (Some(n), _) => Text::data(n.as_str()),
            (None, true) => t::editor::status_plain(),
            (None, false) => Text::data("…"),
        };
        // What fits (narrow blocks): the least important parts are left out, see `visible_parts`.
        let measure = |text: &Text| {
            ui.painter()
                .layout_no_wrap_t(text, egui::TextStyle::Button.resolve(ui.style()), weak)
                .size()
                .x
                + PART_OVERHEAD
        };
        let present = |p: StatusPart| match p {
            StatusPart::Selection => !sel.is_empty(),
            StatusPart::Modified => self.is_modified(),
            StatusPart::ReadOnly => self.is_read_only(),
            _ => true,
        };
        let texts: Vec<(StatusPart, Text)> = StatusPart::ALL
            .into_iter()
            .filter(|p| present(*p))
            .map(|p| {
                let text = match p {
                    StatusPart::Position => pos_text.clone(),
                    StatusPart::Selection => sel_text.clone(),
                    StatusPart::Modified => t::editor::status_modified(),
                    StatusPart::ReadOnly => t::editor::status_read_only(),
                    StatusPart::Zoom => zoom_text.clone(),
                    StatusPart::Wrap => t::editor::status_wrap(),
                    StatusPart::Encoding => enc.label(),
                    StatusPart::LineEnding => le_label.clone(),
                    StatusPart::Indent => unit.label(),
                    StatusPart::Syntax => label.clone(),
                };
                (p, text)
            })
            .collect();
        let widths: Vec<(StatusPart, f32)> = texts.iter().map(|(p, t)| (*p, measure(t))).collect();
        let shown = visible_parts(&widths, ui.available_width());
        let show = |p: StatusPart| shown.contains(&p);
        // Parts left out in a narrow block show in the tooltip of the bar (as in the other
        // status lines); buttons drawn later lie on top and keep their own tooltips.
        let left_out: Vec<Text> = texts
            .iter()
            .filter(|(p, _)| !show(*p))
            .map(|(_, text)| text.clone())
            .collect();
        if !left_out.is_empty() {
            let tip = omitted_tooltip(&left_out);
            ui.interact(
                rect,
                Id::unique("editor-status-omitted"),
                egui::Sense::hover(),
            )
            .on_hover_t(tip);
        }
        ui.add(label_styled(&pos_text, |r| r.color(weak)));
        if show(StatusPart::Selection) {
            ui.add(label_styled(&sel_text, |r| r.color(weak)));
        }
        if show(StatusPart::Modified) {
            ui.add(label_styled(t::editor::status_modified(), |r| {
                r.color(weak)
            }));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if show(StatusPart::Zoom)
                && ui
                    .small_button_t(&zoom_text)
                    .on_hover_t(t::editor::status_zoom_tip())
                    .clicked()
            {
                self.set_zoom(1.0);
            }
            if show(StatusPart::Wrap) {
                let mut wrap = self.wrap();
                if ui
                    .selectable_label_t(wrap, t::editor::status_wrap())
                    .on_hover_t(t::editor::status_wrap_tip())
                    .clicked()
                {
                    wrap = !wrap;
                    self.set_wrap(wrap);
                }
            }
            if show(StatusPart::Encoding) {
                ui.menu_button_t(enc.label(), |ui| {
                    for e in Encoding::ALL {
                        if ui.selectable_label_t(e == enc, e.label()).clicked() {
                            self.set_encoding(e);
                            ui.close();
                        }
                    }
                    if self.offer_reopen {
                        ui.separator();
                        ui.menu_button_t(t::editor::status_reopen(), |ui| {
                            for e in Encoding::REOPEN {
                                if ui
                                    .button_t(e.label())
                                    .on_hover_t(t::editor::status_reopen_tip())
                                    .clicked()
                                {
                                    self.events.push(EditorEvent::ReopenRequested(e));
                                    ui.close();
                                }
                            }
                        });
                    }
                });
            }
            if show(StatusPart::LineEnding) {
                ui.menu_button_t(&le_label, |ui| {
                    for l in LineEnding::ALL {
                        if ui
                            .selectable_label_t(l == le, Text::data(l.label()))
                            .clicked()
                        {
                            self.set_line_ending(l);
                            ui.close();
                        }
                    }
                });
            }
            if show(StatusPart::Indent) {
                ui.menu_button_t(unit.label(), |ui| {
                    for u in [
                        IndentUnit::Tab,
                        IndentUnit::Spaces(2),
                        IndentUnit::Spaces(4),
                        IndentUnit::Spaces(8),
                    ] {
                        if ui.selectable_label_t(u == unit, u.label()).clicked() {
                            self.set_indent_unit(u);
                            ui.close();
                        }
                    }
                });
            }
            if show(StatusPart::Syntax) {
                ui.menu_button_t(&label, |ui| {
                    let names = self.syntax_list.get_or_insert_with(syntax_names).clone();
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            if ui
                                .selectable_label_t(
                                    name.is_none() && resolved,
                                    t::editor::status_plain(),
                                )
                                .clicked()
                            {
                                self.set_syntax(SyntaxChoice::Plain);
                                ui.close();
                            }
                            for n in &names {
                                if ui
                                    .selectable_label_t(
                                        name.as_deref() == Some(n.as_str()),
                                        Text::data(n.as_str()),
                                    )
                                    .clicked()
                                {
                                    self.set_syntax(SyntaxChoice::Name(n.clone()));
                                    ui.close();
                                }
                            }
                        });
                });
            }
            if show(StatusPart::ReadOnly) {
                ui.add(label_styled(t::editor::status_read_only(), |r| {
                    r.color(style.accent)
                }));
            }
        });
    }
}

/// A part of the editor's status bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StatusPart {
    Position,
    Modified,
    ReadOnly,
    Syntax,
    LineEnding,
    Encoding,
    Wrap,
    Indent,
    Zoom,
    Selection,
}

impl StatusPart {
    /// By importance, most important first: when the bar is too narrow, parts are left out from
    /// the end of this list. The cursor position always stays; unsaved changes and read-only
    /// state are warnings and come next; then the file's format (syntax, line ending, encoding),
    /// then the display options (wrap, indent, zoom - also reachable by keys); the size of the
    /// selection is least important.
    pub(crate) const ALL: [StatusPart; 10] = [
        StatusPart::Position,
        StatusPart::Modified,
        StatusPart::ReadOnly,
        StatusPart::Syntax,
        StatusPart::LineEnding,
        StatusPart::Encoding,
        StatusPart::Wrap,
        StatusPart::Indent,
        StatusPart::Zoom,
        StatusPart::Selection,
    ];
}

/// Extra width of a part besides its text (button padding and spacing).
const PART_OVERHEAD: f32 = 20.0;

/// The parts (with their widths, in order of importance) that fit into `avail` points: parts
/// are taken in order until one does not fit; that one and all less important ones are left
/// out. The first part is always kept.
pub(crate) fn visible_parts(parts: &[(StatusPart, f32)], avail: f32) -> Vec<StatusPart> {
    let mut used = 0.0;
    let mut out = Vec::new();
    for (i, (part, w)) in parts.iter().enumerate() {
        used += w;
        if i > 0 && used > avail {
            break;
        }
        out.push(*part);
    }
    out
}

/// Tooltip text for the status parts that did not fit.
pub(crate) fn omitted_tooltip(parts: &[Text]) -> Text {
    let mut joined = Vec::with_capacity(parts.len() * 2);
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            joined.push(Text::data(" · "));
        }
        joined.push(part.clone());
    }
    t::editor::status_omitted(concat_texts(&joined))
}

/// The texts one after the other.
fn concat_texts(parts: &[Text]) -> Text {
    let mut it = parts.iter();
    let Some(first) = it.next() else {
        return Text::data("");
    };
    it.fold(first.clone(), t::editor::concat)
}

/// Adds a text field of a bar: the host's ([`crate::FieldFn`]) or a plain egui one.
fn add_field(
    field_fn: Option<crate::FieldFn>,
    ui: &mut Ui,
    id: Id,
    edit: TextEdit<'_>,
) -> egui::Response {
    match field_fn {
        Some(f) => f(ui, id, edit),
        None => ui.add(edit.id(id)),
    }
}

/// Selects the whole text of the text field `id`.
fn select_all(ctx: &egui::Context, id: Id, text: &str) {
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    let n = text.chars().count();
    state
        .cursor
        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(n))));
    state.store(ctx, id);
}

/// "12" or "12:5" (1-based) → (line, column), 0-based; `None` when invalid.
pub(crate) fn parse_goto(input: &str, lines: usize) -> Option<(usize, usize)> {
    let input = input.trim();
    let (l, c) = match input.split_once([':', ',']) {
        Some((l, c)) => (l.trim(), Some(c.trim())),
        None => (input, None),
    };
    let line: usize = l.parse().ok()?;
    if line == 0 || line > lines.max(1) {
        return None;
    }
    let col = match c {
        Some(c) => c.parse::<usize>().ok()?.saturating_sub(1),
        None => 0,
    };
    Some((line - 1, col))
}

#[cfg(test)]
mod tests {

    #[test]
    fn find_bar_wraps_in_a_narrow_block() {
        assert_eq!(find_bar_rows(900.0, false), 1);
        assert_eq!(find_bar_rows(900.0, true), 2);
        assert_eq!(find_bar_rows(300.0, false), 2);
        assert_eq!(find_bar_rows(300.0, true), 3);
        assert!(find_bar_is_narrow(FIND_WIDE_MIN - 1.0));
        assert!(!find_bar_is_narrow(FIND_WIDE_MIN));
    }
    use super::*;

    #[test]
    fn omitted_parts_listed_in_tooltip() {
        let tip = omitted_tooltip(&[Text::data("UTF-8"), Text::data("100 %")]);
        assert_eq!(
            tip.resolve_in(tangram_i18n::Lang::En),
            "Hidden (block too narrow): UTF-8 · 100 %"
        );
        assert_eq!(
            tip.resolve_in(tangram_i18n::Lang::De),
            "Ausgeblendet (Block zu schmal): UTF-8 · 100 %"
        );
    }

    #[test]
    fn narrow_status_bar_drops_the_least_important_parts() {
        let parts = [
            (StatusPart::Position, 80.0),
            (StatusPart::Modified, 60.0),
            (StatusPart::Syntax, 70.0),
            (StatusPart::Zoom, 50.0),
        ];
        assert_eq!(visible_parts(&parts, 300.0).len(), 4);
        assert_eq!(
            visible_parts(&parts, 215.0),
            [
                StatusPart::Position,
                StatusPart::Modified,
                StatusPart::Syntax
            ]
        );
        assert_eq!(visible_parts(&parts, 100.0), [StatusPart::Position]);
        // The position stays even if nothing fits.
        assert_eq!(visible_parts(&parts, 10.0), [StatusPart::Position]);
        assert!(visible_parts(&[], 10.0).is_empty());
    }

    #[test]
    fn importance_order_has_the_position_first_and_the_selection_last() {
        assert_eq!(StatusPart::ALL[0], StatusPart::Position);
        assert_eq!(StatusPart::ALL[9], StatusPart::Selection);
    }

    #[test]
    fn goto_input() {
        assert_eq!(parse_goto("12", 100), Some((11, 0)));
        assert_eq!(parse_goto(" 3:7 ", 100), Some((2, 6)));
        assert_eq!(parse_goto("1", 0), Some((0, 0)));
        assert_eq!(parse_goto("0", 100), None);
        assert_eq!(parse_goto("101", 100), None);
        assert_eq!(parse_goto("x", 100), None);
    }
}
