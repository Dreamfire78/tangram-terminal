//! Drawing and mouse handling of the editor: only the visible rows are laid out and painted.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CursorIcon, EventFilter, FontId, Galley, Rect, Response, Sense, Stroke, Ui,
    pos2, text::CCursor, text::LayoutJob, vec2,
};

use tangram_i18n::Text;
use tangram_i18n_egui::PainterText;

use crate::buffer::Selection;
use crate::editor::{Editor, EditorEvent, Reveal};
use crate::highlight::LineSpans;
use crate::marks;
use crate::motion;
use crate::style::EditorStyle;
use crate::wrap::{self, Wrap, char_cols};

/// Space between gutter and text.
const PAD: f32 = 6.0;
const SCROLLBAR: f32 = 10.0;
const MIN_THUMB: f32 = 24.0;
/// Time per frame the find bar's search may take.
const FIND_BUDGET: Duration = Duration::from_millis(6);
/// Narrowest wrap width in columns.
const MIN_WRAP_COLS: usize = 8;

/// What [`Editor::show`] returns.
pub struct EditorOutput {
    /// Response of the text area (focus, hover, clicks).
    pub response: Response,
    /// Events since the last frame (e.g. [`EditorEvent::SaveRequested`]).
    pub events: Vec<EditorEvent>,
}

#[derive(Clone, Copy)]
pub(crate) struct Metrics {
    pub font_size: f32,
    pub row_h: f32,
    pub char_w: f32,
}

/// One laid-out visual row on screen.
struct Row {
    line: usize,
    row: usize,
    /// Char range of the row within its line.
    start: usize,
    end: usize,
    last: bool,
    y: f32,
    galley: Arc<Galley>,
    /// Display char index of every char of the row (and the end), when tabs were expanded.
    map: Option<Vec<usize>>,
}

impl Row {
    fn display_index(&self, col: usize) -> usize {
        let col = col.min(self.end - self.start);
        self.map.as_ref().map_or(col, |m| m[col])
    }

    /// Row-relative char nearest to display index `d`.
    fn char_index(&self, d: usize) -> usize {
        let n = self.end - self.start;
        match &self.map {
            None => d.min(n),
            Some(m) => {
                let i = m.partition_point(|&x| x <= d).saturating_sub(1).min(n);
                if i < n && d > m[i] && (d - m[i]) * 2 > m[i + 1] - m[i] {
                    i + 1
                } else {
                    i
                }
            }
        }
    }

    fn x_of(&self, col: usize) -> f32 {
        self.galley
            .pos_from_cursor(CCursor::new(self.display_index(col)))
            .min
            .x
    }
}

impl Editor {
    /// Draws the editor into the remaining space of `ui` and handles its input.
    pub fn show(&mut self, ui: &mut Ui, style: &EditorStyle) -> EditorOutput {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        self.hl.set_dark(style.dark);
        self.hl.poll();

        let font_size = (style.font.size * self.zoom()).max(4.0);
        let font = FontId::new(font_size, style.font.family.clone());
        let (row_h, char_w) =
            ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, 'M').max(1.0)));
        let m = Metrics {
            font_size,
            row_h: row_h.max(1.0),
            char_w,
        };

        let full = ui.available_rect_before_wrap();
        let outer = ui.allocate_rect(full, Sense::hover());
        ui.painter().rect_filled(full, 0.0, style.background);

        // Areas: bars on top, status bar at the bottom, gutter left, scroll bar right.
        let mut rest = full;
        let bar_h = ui.spacing().interact_size.y + 8.0;
        let status = self.show_status_bar.then(|| {
            let r = Rect::from_min_max(pos2(rest.left(), rest.bottom() - bar_h), rest.max);
            rest.max.y = r.top();
            r
        });
        let top_bar_h = if self.find.is_open() {
            let replace = self.find.replace && !self.is_read_only();
            crate::bars::find_bar_rows(full.width(), replace) as f32 * bar_h
        } else if self.goto.is_some() {
            bar_h
        } else {
            0.0
        };
        let top_bar = (top_bar_h > 0.0).then(|| {
            let r = Rect::from_min_max(rest.min, pos2(rest.right(), rest.top() + top_bar_h));
            rest.min.y = r.bottom();
            r
        });
        let n_lines = self.buf.rope.len_lines();
        let digits = (n_lines.max(1).ilog10() as usize + 1).max(3);
        let gutter_w = (digits as f32 + 2.0) * m.char_w;
        let gutter = Rect::from_min_max(rest.min, pos2(rest.left() + gutter_w, rest.bottom()));
        let vbar = Rect::from_min_max(pos2(rest.right() - SCROLLBAR, rest.top()), rest.max);
        let mut text_rect = Rect::from_min_max(
            pos2(gutter.right(), rest.top()),
            pos2(vbar.left(), rest.bottom()),
        );
        let hbar_needed = !self.wrap_enabled
            && self.view.max_width > text_rect.width() - PAD
            && text_rect.height() > 3.0 * SCROLLBAR;
        let hbar = hbar_needed.then(|| {
            let r = Rect::from_min_max(
                pos2(text_rect.left(), text_rect.bottom() - SCROLLBAR),
                text_rect.max,
            );
            text_rect.max.y = r.top();
            r
        });

        let cols = ((text_rect.width() - 2.0 * PAD) / m.char_w)
            .floor()
            .max(1.0) as usize;
        let wrap = Wrap {
            width: self.wrap_enabled.then_some(cols.max(MIN_WRAP_COLS)),
        };
        if wrap != self.view.wrap {
            self.view.wrap = wrap;
            self.view.top_row = 0;
            self.view.offset = 0.0;
            if self.view.reveal == Reveal::None {
                self.view.reveal = Reveal::Nearest;
            }
        }
        let vis_rows = ((text_rect.height() / m.row_h).floor() as usize).max(1);
        self.view.page_rows = vis_rows.saturating_sub(1).max(1);

        // Bars first: they may take the keyboard focus and keys.
        if let Some(r) = top_bar {
            self.top_bar(ui, r, style);
        }

        // Keyboard.
        let resp = ui
            .interact(text_rect, self.id, Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::Text);
        // Keys only count when the text had the focus before this frame: the Enter / Esc that
        // closed a bar (and handed the focus back) must not reach the text.
        let mut had_focus = resp.has_focus();
        if resp.clicked() || resp.drag_started() {
            self.released = false;
        }
        if std::mem::take(&mut self.want_focus) || resp.clicked() || resp.drag_started() {
            resp.request_focus();
            if std::mem::take(&mut self.regain) {
                had_focus = true;
            }
        }
        let focused = resp.has_focus();
        if focused {
            ui.memory_mut(|mem| {
                mem.set_focus_lock_filter(
                    self.id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        } else {
            self.preedit.clear();
        }
        if focused && had_focus {
            // A key and its text event arrive in the same frame: suppression does not carry
            // over to later frames.
            self.suppress_text = false;
            let events = ui.input(|i| i.events.clone());
            for ev in &events {
                self.event(Some(&ctx), ev);
                if self.surrender {
                    // Esc: the rest of this frame's input belongs to the block.
                    break;
                }
            }
        }
        if std::mem::take(&mut self.surrender) {
            ui.memory_mut(|mem| mem.surrender_focus(self.id));
            ctx.request_repaint();
        }

        // Wheel and zoom over the editor.
        if outer.hovered() || ui.rect_contains_pointer(full) {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
            if self.handle_zoom && zoom != 1.0 {
                self.set_zoom(self.zoom() * zoom);
            }
            if scroll != egui::Vec2::ZERO && ui.rect_contains_pointer(rest) {
                self.scroll_px(-scroll.y, m.row_h);
                if !self.wrap_enabled {
                    self.view.scroll_x -= scroll.x;
                }
                ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
            }
        }
        self.scrollbar_v(ui, vbar, vis_rows, style);
        if let Some(r) = hbar {
            self.scrollbar_h(ui, r, text_rect.width(), style);
        }

        if self.find.is_open() && self.find_poll(FIND_BUDGET) {
            ctx.request_repaint();
        }
        self.reveal_cursor(text_rect, vis_rows, m);

        // Rows on screen.
        let rows = self.layout_rows(ui, text_rect, &font, m, style);

        self.view.visible = match (rows.first(), rows.last()) {
            (Some(a), Some(b)) => a.line..b.line + 1,
            _ => 0..0,
        };

        // Mouse.
        self.mouse(ui, &resp, &rows, text_rect, m);

        // Highlighting for the visible lines (colours arrive later; the worker repaints).
        if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
            let viewport = ctx.viewport_id();
            self.hl
                .request(&ctx, viewport, &self.buf.rope, first.line..last.line + 1);
        }

        let window_focused = ui.input(|i| i.focused);
        let (blink_on, next_blink) = self.blink(now);
        let show_cursor = focused && (!window_focused || blink_on || !self.preedit.is_empty());
        let cursor_rect = self.paint_rows(
            ui,
            &rows,
            text_rect,
            &font,
            m,
            style,
            show_cursor && window_focused,
            focused,
        );
        self.paint_gutter(ui, gutter, &rows, &font, m, style);

        if focused {
            if window_focused && self.preedit.is_empty() {
                ctx.request_repaint_after(next_blink);
            }
            let cursor_rect =
                cursor_rect.unwrap_or(Rect::from_min_size(text_rect.min, vec2(2.0, m.row_h)));
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Normal,
                    rect: text_rect,
                    cursor_rect,
                    should_interrupt_composition: false,
                });
            });
        }

        if let Some(r) = status {
            self.status_bar(ui, r, style);
        }

        EditorOutput {
            response: resp,
            events: self.take_events(),
        }
    }

    /// Scrolls by `dy` pixels (positive = towards the end).
    pub(crate) fn scroll_px(&mut self, dy: f32, row_h: f32) {
        let top = |e: &Self| (e.view.top_line, e.view.top_row);
        let mut off = self.view.offset + dy;
        while off >= row_h {
            let before = top(self);
            self.scroll_rows(1);
            if before == top(self) {
                off = 0.0;
                break;
            }
            off -= row_h;
        }
        while off < 0.0 {
            let before = top(self);
            self.scroll_rows(-1);
            if before == top(self) {
                off = 0.0;
                break;
            }
            off += row_h;
        }
        // The last row does not scroll further out of view.
        let (l, r) = top(self);
        if self.view.wrap.step_rows(&self.buf.rope, l, r, 1) == (l, r) {
            off = 0.0;
        }
        self.view.offset = off;
    }

    /// Brings the cursor into view if asked for (after keyboard moves and edits).
    fn reveal_cursor(&mut self, text_rect: Rect, vis_rows: usize, m: Metrics) {
        let mode = std::mem::replace(&mut self.view.reveal, Reveal::None);
        let rope = &self.buf.rope;
        let wrap = self.view.wrap;
        let n = rope.len_lines();
        // Keep the scroll position inside the document.
        if self.view.top_line >= n {
            self.view.top_line = n.saturating_sub(1);
            self.view.top_row = 0;
        }
        if mode == Reveal::None {
            return;
        }
        let head = self.sel.head.min(rope.len_chars());
        let cur = wrap.visual(rope, head);
        let target = (cur.line, cur.row);
        let top = (self.view.top_line, self.view.top_row);
        let full_rows = if self.view.offset > 0.0 {
            vis_rows.saturating_sub(1).max(1)
        } else {
            vis_rows
        };
        let visible = target >= top && {
            let mut at = top;
            let mut found = false;
            for _ in 0..full_rows {
                if at == target {
                    found = true;
                    break;
                }
                let next = wrap.step_rows(rope, at.0, at.1, 1);
                if next == at {
                    break;
                }
                at = next;
            }
            found && !(target == top && self.view.offset > 0.0)
        };
        if !visible {
            let back = match mode {
                Reveal::Center => vis_rows / 2,
                _ if target < top => 0,
                _ => vis_rows.saturating_sub(1),
            };
            let (l, r) = wrap.step_rows(rope, cur.line, cur.row, -(back as isize));
            self.view.top_line = l;
            self.view.top_row = r;
            self.view.offset = 0.0;
        }
        if !self.wrap_enabled {
            let x = cur.col as f32 * m.char_w;
            let w = text_rect.width() - 2.0 * PAD;
            let margin = (4.0 * m.char_w).min(w / 3.0);
            if x < self.view.scroll_x + margin {
                self.view.scroll_x = (x - margin).max(0.0);
            } else if x > self.view.scroll_x + w - margin {
                self.view.scroll_x = x - w + margin;
            }
            self.view.max_width = self.view.max_width.max(x + margin + 2.0 * PAD);
        }
    }

    fn layout_rows(
        &mut self,
        ui: &Ui,
        text_rect: Rect,
        font: &FontId,
        m: Metrics,
        style: &EditorStyle,
    ) -> Vec<Row> {
        let rope = &self.buf.rope;
        let wrap = self.view.wrap;
        let n = rope.len_lines();
        let mut rows = Vec::new();
        let mut y = text_rect.top() - self.view.offset;
        let mut line = self.view.top_line.min(n.saturating_sub(1));
        let mut first_row = self.view.top_row;
        let mut widest: f32 = 0.0;
        while y < text_rect.bottom() && line < n {
            let text = wrap::display_line(rope, line);
            let starts = wrap::row_starts(&text, wrap.width);
            first_row = first_row.min(starts.len() - 1);
            // Byte offset of every row start, and the char count.
            let mut bytes = Vec::with_capacity(starts.len() + 1);
            let mut k = 0;
            let mut chars = 0;
            for (i, (b, _)) in text.char_indices().enumerate() {
                while k < starts.len() && starts[k] == i {
                    bytes.push(b);
                    k += 1;
                }
                chars = i + 1;
            }
            while bytes.len() < starts.len() {
                bytes.push(text.len());
            }
            bytes.push(text.len());
            let spans = self.hl.spans(line).cloned();
            for r in first_row..starts.len() {
                if y >= text_rect.bottom() {
                    break;
                }
                let start = starts[r];
                let end = starts.get(r + 1).copied().unwrap_or(chars);
                let (galley, map) = row_galley(
                    ui,
                    &text[bytes[r]..bytes[r + 1]],
                    bytes[r],
                    spans.as_ref(),
                    font,
                    style.text,
                );
                widest = widest.max(galley.size().x);
                rows.push(Row {
                    line,
                    row: r,
                    start,
                    end,
                    last: r + 1 == starts.len(),
                    y,
                    galley,
                    map,
                });
                y += m.row_h;
            }
            line += 1;
            first_row = 0;
        }
        if !self.wrap_enabled {
            self.view.max_width = self.view.max_width.max(widest + 2.0 * PAD + 2.0 * m.char_w);
            let max_x = (self.view.max_width - text_rect.width()).max(0.0);
            self.view.scroll_x = self.view.scroll_x.clamp(0.0, max_x);
        } else {
            self.view.scroll_x = 0.0;
        }
        rows
    }

    /// Char position under the pointer.
    fn pos_at(&self, p: egui::Pos2, rows: &[Row], text_rect: Rect, m: Metrics) -> usize {
        let rope = &self.buf.rope;
        let Some(first) = rows.first() else {
            return 0;
        };
        let row = rows
            .iter()
            .find(|r| p.y < r.y + m.row_h)
            .unwrap_or_else(|| rows.last().unwrap_or(first));
        if p.y >= row.y + m.row_h && row.line + 1 >= rope.len_lines() && row.last {
            return rope.len_chars();
        }
        let origin_x = text_rect.left() + PAD - self.view.scroll_x;
        let d = row
            .galley
            .cursor_from_pos(vec2(p.x - origin_x, m.row_h / 2.0))
            .index
            .0;
        let mut col = row.char_index(d);
        if !row.last && row.end > row.start {
            col = col.min(row.end - row.start - 1);
        }
        rope.line_to_char(row.line) + row.start + col
    }

    fn mouse(&mut self, ui: &Ui, resp: &Response, rows: &[Row], text_rect: Rect, m: Metrics) {
        let pressed_here = resp.is_pointer_button_down_on();
        if let Some(p) = resp.interact_pointer_pos() {
            let pos = self.pos_at(p, rows, text_rect, m);
            let rope = &self.buf.rope;
            let shift = ui.input(|i| i.modifiers.shift);
            if resp.triple_clicked() {
                let line = rope.char_to_line(pos.min(rope.len_chars()));
                let r = motion::full_line_range(rope, line);
                self.sel = Selection::new(r.start, r.end);
                self.dragging = false;
            } else if resp.double_clicked() {
                let w = motion::word_at(rope, pos);
                self.sel = Selection::new(w.start, w.end);
                self.dragging = false;
            } else if ui.input(|i| i.pointer.primary_pressed()) && pressed_here {
                self.sel = if shift {
                    Selection::new(self.sel.anchor, pos)
                } else {
                    Selection::caret(pos)
                };
                self.want_col = None;
                self.dragging = true;
                self.blink_start = Instant::now();
            } else if self.dragging && pressed_here {
                self.sel.head = pos;
                self.want_col = None;
                // Dragging past the top / bottom edge scrolls.
                if p.y < text_rect.top() {
                    self.scroll_rows(-1);
                    ui.ctx().request_repaint();
                } else if p.y > text_rect.bottom() {
                    self.scroll_rows(1);
                    ui.ctx().request_repaint();
                }
                if !self.wrap_enabled {
                    if p.x < text_rect.left() {
                        self.view.scroll_x = (self.view.scroll_x - m.char_w).max(0.0);
                        ui.ctx().request_repaint();
                    } else if p.x > text_rect.right() {
                        self.view.scroll_x += m.char_w;
                        ui.ctx().request_repaint();
                    }
                }
            }
        }
        if !pressed_here {
            self.dragging = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_rows(
        &self,
        ui: &Ui,
        rows: &[Row],
        text_rect: Rect,
        font: &FontId,
        m: Metrics,
        style: &EditorStyle,
        draw_cursor: bool,
        focused: bool,
    ) -> Option<Rect> {
        let painter = ui.painter_at(text_rect);
        let rope = &self.buf.rope;
        let origin_x = text_rect.left() + PAD - self.view.scroll_x;
        let sel = self.sel.range();
        let head = self.sel.head.min(rope.len_chars());
        let cur = self.view.wrap.visual(rope, head);
        let query = self.find.current_query();
        let mut matches: Option<(usize, Vec<std::ops::Range<usize>>)> = None;
        let mut cursor_rect = None;
        let radius = f32::from(style.corner_radius).min(m.row_h / 4.0);
        let mut row_marks: Vec<(Rect, marks::MarkKind)> = Vec::new();
        for row in rows {
            row_marks.clear();
            let y = row.y;
            let line_start = rope.line_to_char(row.line);
            let abs = line_start + row.start..line_start + row.end;
            let row_rect =
                |x0: f32, x1: f32| Rect::from_min_max(pos2(x0, y), pos2(x1, y + m.row_h));

            if sel.is_empty() && row.line == cur.line && style.current_line != Color32::TRANSPARENT
            {
                painter.rect_filled(
                    row_rect(text_rect.left(), text_rect.right()),
                    0.0,
                    style.current_line,
                );
            }
            if let Some(q) = query {
                if matches.as_ref().is_none_or(|(l, _)| *l != row.line) {
                    let text = wrap::display_line(rope, row.line);
                    matches = Some((row.line, q.matches_in_line(&text)));
                }
                if let Some((_, ms)) = &matches {
                    for mr in ms {
                        if let Some(part) = marks::in_row(mr, &(row.start..row.end)) {
                            let r = row_rect(
                                origin_x + row.x_of(part.start - row.start),
                                origin_x + row.x_of(part.end - row.start),
                            );
                            let whole = line_start + mr.start..line_start + mr.end;
                            let kind = marks::kind(&whole, &sel);
                            // Fill first (under the selection and the text).
                            let (fill, border) = match kind {
                                marks::MarkKind::Other => (style.search_match, None),
                                marks::MarkKind::Current => {
                                    (style.search_current, Some(style.search_current_border))
                                }
                            };
                            painter.rect_filled(r, radius, fill);
                            if let Some(c) = border {
                                painter.rect_stroke(
                                    r,
                                    radius,
                                    Stroke::new(1.0, c),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            row_marks.push((r, kind));
                        }
                    }
                }
            }
            // Selection; a selected line break shows as a little extra width.
            let through_break = row.last && sel.start <= abs.end && sel.end > abs.end;
            let a = sel.start.max(abs.start);
            let b = sel.end.min(abs.end);
            let current_mark = marks::skip_selection(row_marks.iter().map(|(_, k)| *k));
            // The x range of selected text on this row (the text there gets a fixed colour).
            let mut selected_x: Option<(f32, f32)> = None;
            if (a < b || (through_break && sel.start <= abs.end)) && !current_mark {
                let x0 = origin_x + row.x_of(a.min(abs.end) - abs.start);
                let mut x1 = origin_x + row.x_of(b.max(a.min(abs.end)) - abs.start);
                if through_break {
                    x1 += m.char_w * 0.6;
                }
                painter.rect_filled(row_rect(x0, x1), 0.0, style.selection);
                if a < b {
                    selected_x = Some((x0, x1));
                }
            }
            // Text: syntax colours outside the matches and the selection, a fixed colour inside
            // (the match text on a match, the selection text on selected text), so both are
            // readable on any syntax colour in both designs.
            let galley_at = pos2(origin_x, y);
            if row_marks.is_empty() && selected_x.is_none() {
                painter.galley(galley_at, Arc::clone(&row.galley), style.text);
            } else {
                // Only rows with matches or a selection are split (each clip is a draw call of
                // its own); a fully selected row stays one draw call.
                let mut holes: Vec<(f32, f32, Color32)> = row_marks
                    .iter()
                    .map(|(r, _)| (r.min.x, r.max.x, style.search_match_text))
                    .collect();
                if let Some((x0, x1)) = selected_x {
                    // A match keeps its own text colour where it lies under the selection.
                    let match_x: Vec<(f32, f32)> = holes.iter().map(|h| (h.0, h.1)).collect();
                    for (a, b) in marks::gaps(x0, x1, &match_x) {
                        holes.push((a, b, style.selection_text));
                    }
                    holes.sort_by(|p, q| p.0.total_cmp(&q.0));
                }
                let spans: Vec<(f32, f32)> = holes.iter().map(|h| (h.0, h.1)).collect();
                for (x0, x1) in marks::gaps(text_rect.left(), text_rect.right(), &spans) {
                    painter.with_clip_rect(row_rect(x0, x1)).galley(
                        galley_at,
                        Arc::clone(&row.galley),
                        style.text,
                    );
                }
                for (x0, x1, color) in &holes {
                    painter
                        .with_clip_rect(row_rect(*x0, *x1))
                        .galley_with_override_text_color(
                            galley_at,
                            Arc::clone(&row.galley),
                            *color,
                        );
                }
            }

            if (row.line, row.row) == (cur.line, cur.row) {
                let col = (head - line_start).saturating_sub(row.start);
                let x = origin_x + row.x_of(col);
                let rect = Rect::from_min_max(pos2(x, y), pos2(x + 2.0, y + m.row_h));
                cursor_rect = Some(rect);
                if !self.preedit.is_empty() {
                    let g = painter.layout_no_wrap_t(
                        Text::data(self.preedit.clone()),
                        font.clone(),
                        style.text,
                    );
                    let r = Rect::from_min_size(pos2(x, y), vec2(g.size().x, m.row_h));
                    painter.rect_filled(r, 0.0, style.background);
                    painter.galley(pos2(x, y), g, style.text);
                    painter.hline(r.x_range(), r.bottom() - 1.0, Stroke::new(1.0, style.text));
                } else if draw_cursor {
                    painter.rect_filled(rect, 0.0, style.cursor);
                } else if focused {
                    // Window in the background: hollow cursor.
                    painter.rect_stroke(
                        rect,
                        0.0,
                        Stroke::new(1.0, style.cursor),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        cursor_rect
    }

    fn paint_gutter(
        &self,
        ui: &Ui,
        gutter: Rect,
        rows: &[Row],
        font: &FontId,
        m: Metrics,
        style: &EditorStyle,
    ) {
        let painter = ui.painter_at(gutter);
        painter.rect_filled(gutter, 0.0, style.gutter_background);
        let (cur_line, _) = self.cursor();
        let small = FontId::new(m.font_size * 0.9, font.family.clone());
        for row in rows.iter().filter(|r| r.row == 0) {
            let color = if row.line == cur_line {
                style.line_number_current
            } else {
                style.line_number
            };
            painter.text_t(
                pos2(gutter.right() - m.char_w, row.y + m.row_h / 2.0),
                egui::Align2::RIGHT_CENTER,
                Text::data((row.line + 1).to_string()),
                small.clone(),
                color,
            );
        }
    }

    fn scrollbar_v(&mut self, ui: &Ui, track: Rect, vis_rows: usize, style: &EditorStyle) {
        let n = self.buf.rope.len_lines();
        let max_top = n.saturating_sub(1);
        if max_top == 0 && self.view.top_line == 0 {
            self.view.vbar_grab = None;
            return;
        }
        let total = (n + vis_rows.saturating_sub(1)) as f32;
        let h = track.height();
        let thumb_h = (vis_rows as f32 / total * h).clamp(MIN_THUMB.min(h), h);
        let span = (h - thumb_h).max(1.0);
        let frac = self.view.top_line as f32 / max_top.max(1) as f32;
        let thumb_y = track.top() + frac.clamp(0.0, 1.0) * span;
        let resp = ui.interact(track, self.id.with("vbar"), Sense::click_and_drag());
        if let Some(p) = resp.interact_pointer_pos()
            && resp.is_pointer_button_down_on()
        {
            let grab = *self.view.vbar_grab.get_or_insert_with(|| {
                if (thumb_y..thumb_y + thumb_h).contains(&p.y) {
                    p.y - thumb_y
                } else {
                    thumb_h / 2.0
                }
            });
            let f = ((p.y - grab - track.top()) / span).clamp(0.0, 1.0);
            self.view.top_line = (f * max_top as f32).round() as usize;
            self.view.top_row = 0;
            self.view.offset = 0.0;
        } else {
            self.view.vbar_grab = None;
        }
        let active = resp.hovered() || self.view.vbar_grab.is_some();
        paint_thumb(
            ui,
            Rect::from_min_size(
                pos2(track.left() + 2.0, thumb_y),
                vec2(track.width() - 4.0, thumb_h),
            ),
            active,
            style,
        );
    }

    fn scrollbar_h(&mut self, ui: &Ui, track: Rect, view_w: f32, style: &EditorStyle) {
        let content = self.view.max_width.max(view_w);
        let w = track.width();
        let thumb_w = (view_w / content * w).clamp(MIN_THUMB.min(w), w);
        let span = (w - thumb_w).max(1.0);
        let max_x = (content - view_w).max(1.0);
        let thumb_x = track.left() + (self.view.scroll_x / max_x).clamp(0.0, 1.0) * span;
        let resp = ui.interact(track, self.id.with("hbar"), Sense::click_and_drag());
        if let Some(p) = resp.interact_pointer_pos()
            && resp.is_pointer_button_down_on()
        {
            let grab = *self.view.hbar_grab.get_or_insert_with(|| {
                if (thumb_x..thumb_x + thumb_w).contains(&p.x) {
                    p.x - thumb_x
                } else {
                    thumb_w / 2.0
                }
            });
            let f = ((p.x - grab - track.left()) / span).clamp(0.0, 1.0);
            self.view.scroll_x = f * max_x;
        } else {
            self.view.hbar_grab = None;
        }
        let active = resp.hovered() || self.view.hbar_grab.is_some();
        paint_thumb(
            ui,
            Rect::from_min_size(
                pos2(thumb_x, track.top() + 2.0),
                vec2(thumb_w, track.height() - 4.0),
            ),
            active,
            style,
        );
    }
}

fn paint_thumb(ui: &Ui, rect: Rect, active: bool, style: &EditorStyle) {
    let color = if active {
        style.weak_text.gamma_multiply(0.8)
    } else {
        style.weak_text.gamma_multiply(0.4)
    };
    let r = rect.width().min(rect.height()) / 2.0;
    ui.painter().rect_filled(rect, r, color);
}

/// Lays out one row. Tabs are expanded to spaces (to the next tab stop of the row); the map
/// then gives the display index of every char.
fn row_galley(
    ui: &Ui,
    text: &str,
    byte_base: usize,
    spans: Option<&LineSpans>,
    font: &FontId,
    color: Color32,
) -> (Arc<Galley>, Option<Vec<usize>>) {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut map = text.contains('\t').then(Vec::new);
    let fmt = |color: Color32, italics: bool| egui::TextFormat {
        font_id: font.clone(),
        color,
        italics,
        ..Default::default()
    };
    let spans: &[crate::highlight::Span] = spans.map_or(&[], |s| s);
    let mut si = 0;
    let mut cur = (color, false);
    let mut piece = String::new();
    let mut disp = 0;
    let mut col = 0;
    for (b, c) in text.char_indices() {
        let at = byte_base + b;
        while si < spans.len() && spans[si].range.end <= at {
            si += 1;
        }
        let look = match spans.get(si) {
            Some(s) if s.range.start <= at => (s.color, s.italic),
            _ => (color, false),
        };
        if look != cur && !piece.is_empty() {
            tangram_i18n_egui::append(&mut job, Text::data(&piece), 0.0, fmt(cur.0, cur.1));
            piece.clear();
        }
        cur = look;
        if let Some(m) = &mut map {
            m.push(disp);
        }
        let w = char_cols(c, col);
        if c == '\t' {
            piece.extend(std::iter::repeat_n(' ', w));
            disp += w;
        } else {
            piece.push(c);
            disp += 1;
        }
        col += w;
    }
    if let Some(m) = &mut map {
        m.push(disp);
    }
    if !piece.is_empty() {
        tangram_i18n_egui::append(&mut job, Text::data(&piece), 0.0, fmt(cur.0, cur.1));
    }
    if job.sections.is_empty() {
        tangram_i18n_egui::append(&mut job, Text::data(""), 0.0, fmt(color, false));
    }
    (tangram_i18n_egui::layout_job(ui, job), map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{Encoding, LineEnding, PreparedText};
    use eframe::egui::{
        Event, FontData, FontDefinitions, FontFamily, Key, Modifiers, PointerButton, RawInput,
    };

    const HACK: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/hack-nerd-font/HackNerdFontMono-Regular.ttf"
    ));

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        let mut defs = FontDefinitions::empty();
        defs.font_data
            .insert("hack".into(), Arc::new(FontData::from_static(HACK)));
        for fam in [FontFamily::Monospace, FontFamily::Proportional] {
            defs.families.insert(fam, vec!["hack".into()]);
        }
        ctx.set_fonts(defs);
        ctx
    }

    fn frame(ctx: &egui::Context, e: &mut Editor, events: Vec<Event>) -> Vec<EditorEvent> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
            events,
            focused: true,
            ..Default::default()
        };
        let mut out = Vec::new();
        let style = EditorStyle::default();
        let mut full = ctx.run_ui(input, |ui| {
            out = e.show(ui, &style).events;
        });
        full.textures_delta.clear();
        out
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn editor(text: &str) -> Editor {
        let mut e = Editor::new("view-test");
        e.load(PreparedText::with_line_ending(
            text,
            Encoding::Utf8,
            LineEnding::Lf,
        ));
        e.show_status_bar = false;
        e
    }

    #[test]
    fn draws_only_visible_lines_and_follows_the_cursor() {
        let ctx = context();
        let src: String = (0..100_000).map(|i| format!("line {i}\n")).collect();
        let mut e = editor(&src);
        e.request_focus();
        frame(&ctx, &mut e, vec![]);
        frame(&ctx, &mut e, vec![]);
        let vis = e.visible_lines();
        assert_eq!(vis.start, 0);
        assert!(vis.len() > 10 && vis.len() < 100, "{vis:?}");
        // Ctrl+End: the view jumps to the end.
        frame(&ctx, &mut e, vec![key(Key::End, Modifiers::COMMAND)]);
        frame(&ctx, &mut e, vec![]);
        assert_eq!(e.cursor().0, 100_000);
        assert!(
            e.visible_lines().contains(&100_000),
            "{:?}",
            e.visible_lines()
        );
        // Typing goes into the text; Ctrl+S is reported.
        frame(&ctx, &mut e, vec![Event::Text("x".into())]);
        assert!(e.text().ends_with("line 99999\nx"));
        let events = frame(&ctx, &mut e, vec![key(Key::S, Modifiers::COMMAND)]);
        assert!(events.contains(&EditorEvent::SaveRequested));
        // Scrolling does not move the cursor.
        e.goto_line(0);
        frame(&ctx, &mut e, vec![]);
        e.scroll_lines(500);
        frame(&ctx, &mut e, vec![]);
        assert_eq!(e.visible_lines().start, 500);
        assert_eq!(e.cursor(), (0, 0));
    }

    #[test]
    fn click_places_the_cursor() {
        let ctx = context();
        let mut e = editor("first line\nsecond line\nthird line\n");
        frame(&ctx, &mut e, vec![]);
        // Row height and text start from the layout: click into the middle of line 2.
        let row_h = ctx.fonts_mut(|f| f.row_height(&FontId::monospace(14.0)));
        let y = row_h * 1.5;
        let x = 200.0;
        let pos = pos2(x, y);
        frame(
            &ctx,
            &mut e,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        frame(
            &ctx,
            &mut e,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(e.cursor().0, 1, "second line");
        assert!(e.cursor().1 > 0);
    }

    #[test]
    fn wrapped_rows_and_vertical_moves() {
        let ctx = context();
        let long = "word ".repeat(200);
        let mut e = editor(&format!("{long}\nnext"));
        e.set_wrap(true);
        e.request_focus();
        frame(&ctx, &mut e, vec![]);
        frame(&ctx, &mut e, vec![]);
        let w = e.view.wrap;
        assert!(w.width.is_some());
        let rows = w.row_count(&e.buf.rope, 0);
        assert!(rows > 5, "a 1000-char line wraps into several rows: {rows}");
        // Down stays in the wrapped line until its last row.
        frame(&ctx, &mut e, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(e.cursor().0, 0);
        assert!(e.cursor().1 > 0);
        for _ in 0..rows {
            frame(&ctx, &mut e, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        }
        assert_eq!(e.cursor().0, 1);
    }

    #[test]
    fn find_bar_opens_and_searches() {
        let ctx = context();
        let mut e = editor("alpha\nbeta\ngamma beta\n");
        e.request_focus();
        frame(&ctx, &mut e, vec![]);
        frame(&ctx, &mut e, vec![key(Key::F, Modifiers::COMMAND)]);
        assert!(e.find.is_open());
        frame(&ctx, &mut e, vec![]);
        // The find field has the focus now and takes the typed text.
        frame(&ctx, &mut e, vec![Event::Text("beta".into())]);
        frame(&ctx, &mut e, vec![]);
        assert_eq!(e.find.pattern, "beta");
        assert_eq!(e.selection(), 6..10);
        assert_eq!(e.text(), "alpha\nbeta\ngamma beta\n", "text unchanged");
    }

    #[test]
    fn goto_bar_jumps_and_its_enter_does_not_reach_the_text() {
        let ctx = context();
        let src: String = (0..1000)
            .map(|i| {
                format!(
                    "line {i}
"
                )
            })
            .collect();
        let mut e = editor(&src);
        e.request_focus();
        frame(&ctx, &mut e, vec![]);
        frame(&ctx, &mut e, vec![key(Key::G, Modifiers::COMMAND)]);
        assert!(e.goto.is_some());
        frame(&ctx, &mut e, vec![]);
        // The field is focused with its text selected: typing replaces it.
        frame(&ctx, &mut e, vec![Event::Text("500".into())]);
        frame(&ctx, &mut e, vec![key(Key::Enter, Modifiers::NONE)]);
        frame(&ctx, &mut e, vec![]);
        assert!(e.goto.is_none());
        assert_eq!(e.cursor(), (499, 0));
        assert!(
            !e.is_modified(),
            "Enter of the bar must not insert a line break"
        );
        assert!(e.visible_lines().contains(&499));
        // The text has the keyboard again.
        frame(&ctx, &mut e, vec![Event::Text("x".into())]);
        assert!(e.text().contains("xline 499"));
    }

    #[test]
    fn idle_frames_do_not_request_repaints_without_focus() {
        let ctx = context();
        let mut e = editor("plain text\n");
        for _ in 0..5 {
            frame(&ctx, &mut e, vec![]);
        }
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
            ..Default::default()
        };
        let style = EditorStyle::default();
        let mut out = ctx.run_ui(input, |ui| {
            e.show(ui, &style);
        });
        out.textures_delta.clear();
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay);
        assert!(
            delay.is_none_or(|d| d > Duration::from_secs(1)),
            "no repaint requested while idle: {delay:?}"
        );
    }
}
