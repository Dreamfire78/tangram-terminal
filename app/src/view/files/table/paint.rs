//! Drawing the table: header with sorting and draggable column widths, only the visible rows,
//! filter field (Ctrl+F) and status line. Sorting and filtering run on a thread of their own.

use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontFamily, FontId, Rect, Sense, Stroke, Vec2, pos2, vec2,
};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};

use super::super::bg::Job;
use super::super::find::{BAR_H, FindBar};
use super::{Table, delimiter_name, filter_rows, sort_rows};
use crate::view::ui;

const STATUS_H: f32 = 22.0;
const MIN_COL: f32 = 32.0;
const BAR_W: f32 = 10.0;

/// What sorting and filtering produced: the sorted rows and the shown (filtered) ones.
type Ordered = (Arc<Vec<u32>>, Arc<Vec<u32>>);

#[derive(Clone, PartialEq)]
struct OrderKey {
    header: bool,
    sort: Option<(usize, bool)>,
    filter: String,
}

pub(crate) struct TableView {
    pub table: Arc<Table>,
    /// The first record is the header (detected, switchable in the menu).
    pub header: bool,
    sort: Option<(usize, bool)>,
    /// Rows in sort order (input of the filter) and the rows shown.
    sorted: Arc<Vec<u32>>,
    shown: Arc<Vec<u32>>,
    key: OrderKey,
    job: Option<(OrderKey, Job<Ordered>)>,
    pub find: Option<FindBar>,
    widths: Vec<f32>,
    /// Points scrolled (x: columns, y: rows).
    pub scroll: Vec2,
    resize: Option<(usize, f32, f32)>,
    vgrab: Option<f32>,
    view: Rect,
    row_h: f32,
}

/// `1234567` as `1.234.567` (de) / `1,234,567` (en).
pub(crate) fn thousands(n: usize) -> Text {
    ui::group(n as u64)
}

impl TableView {
    pub fn new(table: Arc<Table>) -> Self {
        let header = table.detected_header;
        let first = usize::from(header);
        let rows: Arc<Vec<u32>> = Arc::new((first..table.records()).map(|i| i as u32).collect());
        let widths = initial_widths(&table, header);
        Self {
            table,
            header,
            sort: None,
            sorted: rows.clone(),
            shown: rows,
            key: OrderKey {
                header,
                sort: None,
                filter: String::new(),
            },
            job: None,
            find: None,
            widths,
            scroll: Vec2::ZERO,
            resize: None,
            vgrab: None,
            view: Rect::NOTHING,
            row_h: 22.0,
        }
    }

    /// The same settings on a newly parsed table (other delimiter, edited text).
    pub fn replace_table(&mut self, table: Arc<Table>) {
        let keep_header = self.header;
        let scroll = self.scroll;
        let find = self.find.take();
        let mut n = Self::new(table);
        n.header = keep_header;
        n.scroll = scroll;
        n.find = find;
        n.sort = self.sort.filter(|(c, _)| *c < n.table.cols);
        *self = n;
    }

    pub fn set_header(&mut self, on: bool) {
        self.header = on;
        self.widths = initial_widths(&self.table, on);
    }

    pub fn open_find(&mut self) {
        match &mut self.find {
            Some(f) => f.focused = true,
            None => self.find = Some(FindBar::new(t::files::find_table_hint())),
        }
    }

    fn want(&self) -> OrderKey {
        OrderKey {
            header: self.header,
            sort: self.sort,
            filter: self
                .find
                .as_ref()
                .map(|f| f.query().trim().to_owned())
                .unwrap_or_default(),
        }
    }

    /// Starts sorting / filtering when the settings changed; picks up results.
    fn update_order(&mut self, wake: &Arc<dyn Fn() + Send + Sync>) {
        if let Some((k, job)) = &self.job
            && let Some(r) = job.poll()
        {
            let k = k.clone();
            self.job = None;
            if let Ok((sorted, shown)) = r {
                self.sorted = sorted;
                self.shown = shown;
                self.key = k;
            }
        }
        let want = self.want();
        let pending = self.job.as_ref().map(|j| &j.0);
        if want == self.key || pending == Some(&want) {
            return;
        }
        let table = self.table.clone();
        let resort = want.header != self.key.header || want.sort != self.key.sort;
        let sorted = self.sorted.clone();
        let k = want.clone();
        let job = Job::spawn("table", wake.clone(), move || {
            let sorted = if resort {
                Arc::new(sort_rows(
                    &table,
                    k.header,
                    k.sort.map(|s| s.0),
                    k.sort.is_some_and(|s| s.1),
                ))
            } else {
                sorted
            };
            let shown = if k.filter.is_empty() {
                sorted.clone()
            } else {
                Arc::new(filter_rows(&table, &sorted, &k.filter))
            };
            (sorted, shown)
        });
        if let Some(job) = job {
            self.job = Some((want, job));
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Scroll keys; returns whether used.
    pub fn scroll_key(&mut self, key: egui::Key, mods: egui::Modifiers) -> bool {
        use egui::Key;
        let page = (self.view.height() - self.row_h * 2.0).max(self.row_h);
        match key {
            Key::ArrowDown if mods.is_none() => self.scroll.y += self.row_h,
            Key::ArrowUp if mods.is_none() => self.scroll.y -= self.row_h,
            Key::ArrowRight if mods.is_none() => self.scroll.x += 40.0,
            Key::ArrowLeft if mods.is_none() => self.scroll.x -= 40.0,
            Key::PageDown => self.scroll.y += page,
            Key::PageUp => self.scroll.y -= page,
            Key::Home if mods.ctrl || mods.is_none() => self.scroll = Vec2::ZERO,
            Key::End if mods.ctrl || mods.is_none() => self.scroll.y = f32::MAX,
            _ => return false,
        }
        true
    }

    /// First visible row (for restoring).
    pub fn top_row(&self) -> usize {
        (self.scroll.y / self.row_h.max(1.0)) as usize
    }

    pub fn set_top_row(&mut self, row: usize) {
        self.scroll.y = row as f32 * self.row_h;
    }

    /// Draws into `rect`; `scale` is the block zoom.
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        id: egui::Id,
        scale: f32,
        active: bool,
        wake: &Arc<dyn Fn() + Send + Sync>,
    ) {
        self.update_order(wake);
        let size = 13.0 * scale;
        let font = FontId::new(size, FontFamily::Proportional);
        let bold = FontId::new(size, FontFamily::Name(crate::fonts::UI_BOLD.into()));
        self.row_h = (size * 1.7).round();
        let head_h = (size * 2.0).round();
        let mut area = rect;
        if self.find.is_some() {
            let bar = Rect::from_min_size(rect.min, vec2(rect.width(), BAR_H));
            area.min.y = bar.max.y;
            let status = if self.want().filter.is_empty() {
                None
            } else if self.busy() {
                Some(t::files::filtering())
            } else {
                Some(t::files::matches(thousands(self.shown.len())))
            };
            let closed = self
                .find
                .as_mut()
                .is_some_and(|f| f.paint(ui, bar, id.with("filter"), status.as_ref(), active));
            if closed {
                self.find = None;
            }
        }
        let status = Rect::from_min_max(pos2(area.min.x, area.max.y - STATUS_H), area.max);
        let view = Rect::from_min_max(area.min, pos2(area.max.x - BAR_W, status.min.y));
        self.view = view;
        let p = ui.painter_at(area);

        // Columns: row number, then the fields.
        let n = self.shown.len();
        let num_w =
            (p.layout_no_wrap_t(
                thousands(self.table.records().max(1)),
                font.clone(),
                Color32::WHITE,
            )
            .size()
            .x + 16.0)
                .max(36.0);
        while self.widths.len() < self.table.cols {
            self.widths.push(100.0);
        }
        let cols_w: f32 = self.widths.iter().map(|w| w * scale).sum();
        let body_h = (view.height() - head_h).max(0.0);
        let max_x = (cols_w + num_w - view.width()).max(0.0);
        let max_y = (n as f32 * self.row_h - body_h).max(0.0);

        // Wheel (Shift: sideways).
        let d = crate::inputs::view_wheel(ui, view);
        if d != egui::Vec2::ZERO {
            let shift = ui.input(|i| i.modifiers.shift);
            if shift && d.x == 0.0 {
                self.scroll.x -= d.y;
            } else {
                self.scroll -= d;
            }
        }
        // Vertical scroll bar.
        let track = Rect::from_min_max(
            pos2(view.max.x, view.min.y + head_h),
            pos2(area.max.x, view.max.y),
        );
        if max_y > 0.0 {
            let total = n as f32 * self.row_h;
            let th = (track.height() * body_h / total).max(24.0);
            let free = (track.height() - th).max(1.0);
            let ty = track.min.y + free * (self.scroll.y.clamp(0.0, max_y) / max_y);
            let thumb = Rect::from_min_size(pos2(track.min.x + 2.0, ty), vec2(BAR_W - 4.0, th));
            let br = ui.interact(track, id.with("vbar"), Sense::click_and_drag());
            if br.drag_started()
                && let Some(pos) = br.interact_pointer_pos()
            {
                self.vgrab = Some(if thumb.contains(pos) {
                    pos.y - thumb.min.y
                } else {
                    th / 2.0
                });
            }
            if br.dragged()
                && let (Some(g), Some(pos)) = (self.vgrab, br.interact_pointer_pos())
            {
                self.scroll.y = (pos.y - g - track.min.y) / free * max_y;
            }
            if br.drag_stopped() {
                self.vgrab = None;
            }
            p.rect_filled(thumb, 3.0, ui::SCROLLBAR.c());
        }
        self.scroll.x = self.scroll.x.clamp(0.0, max_x);
        self.scroll.y = self.scroll.y.clamp(0.0, max_y);

        // Body rows.
        let body = Rect::from_min_max(pos2(view.min.x, view.min.y + head_h), view.max);
        let first = (self.scroll.y / self.row_h) as usize;
        let rows_on_screen = (body.height() / self.row_h).ceil() as usize + 1;
        let y0 = body.min.y - (self.scroll.y - first as f32 * self.row_h);
        let cells = p.with_clip_rect(body.intersect(p.clip_rect()));
        let x0 = view.min.x + num_w - self.scroll.x;
        for k in 0..rows_on_screen {
            let i = first + k;
            let Some(&rec) = self.shown.get(i) else {
                break;
            };
            let y = y0 + k as f32 * self.row_h;
            let row_rect = Rect::from_min_size(pos2(view.min.x, y), vec2(view.width(), self.row_h));
            if i % 2 == 1 {
                cells.rect_filled(row_rect, 0.0, ui::HOVER.c().gamma_multiply(0.35));
            }
            let fields = self.table.row(rec as usize);
            let mut x = x0;
            for (c, w) in self.widths.iter().enumerate().take(self.table.cols) {
                let w = w * scale;
                if x + w >= view.min.x + num_w && x <= view.max.x {
                    let cell = Rect::from_min_size(pos2(x, y), vec2(w, self.row_h));
                    if let Some(v) = fields.get(c) {
                        if v.contains('\n') {
                            // The substitute for line breaks is not in the usual fonts.
                            crate::fontfallback::note_char('\u{23CE}');
                        }
                        let text: String = v
                            .chars()
                            .take(500)
                            .map(|ch| if ch == '\n' { '⏎' } else { ch })
                            .collect();
                        let numeric = super::number(&text).is_some();
                        let clip =
                            cells.with_clip_rect(cell.shrink2(vec2(6.0, 0.0)).intersect(body));
                        if numeric {
                            clip.text_t(
                                pos2(cell.max.x - 6.0, cell.center().y),
                                Align2::RIGHT_CENTER,
                                Text::data(text),
                                font.clone(),
                                ui::TEXT.c(),
                            );
                        } else {
                            clip.text_t(
                                pos2(cell.min.x + 6.0, cell.center().y),
                                Align2::LEFT_CENTER,
                                Text::data(text),
                                font.clone(),
                                ui::TEXT.c(),
                            );
                        }
                    }
                    cells.line_segment(
                        [
                            pos2(cell.max.x - 0.5, y),
                            pos2(cell.max.x - 0.5, y + self.row_h),
                        ],
                        Stroke::new(1.0, ui::LINE.c().gamma_multiply(0.5)),
                    );
                }
                x += w;
            }
            // Row number (file line of the record).
            let nr = Rect::from_min_size(pos2(view.min.x, y), vec2(num_w, self.row_h));
            cells.rect_filled(nr, 0.0, ui::PANEL.c());
            cells.text_t(
                pos2(nr.max.x - 8.0, nr.center().y),
                Align2::RIGHT_CENTER,
                thousands(rec as usize + 1),
                font.clone(),
                ui::MUTED.c(),
            );
        }
        if n == 0 {
            let msg = if self.want().filter.is_empty() {
                t::files::no_rows()
            } else if self.busy() {
                t::files::filtering_big()
            } else {
                t::files::no_row_matches()
            };
            p.text_t(
                body.center(),
                Align2::CENTER_CENTER,
                msg,
                font.clone(),
                ui::DIM.c(),
            );
        }

        // Header: names, sort marks, column borders to drag.
        let head = Rect::from_min_size(view.min, vec2(view.width(), head_h));
        p.rect_filled(head, 0.0, ui::PANEL.c());
        p.line_segment(
            [
                pos2(head.min.x, head.max.y - 0.5),
                pos2(area.max.x, head.max.y - 0.5),
            ],
            Stroke::new(1.0, ui::LINE),
        );
        let hp = p.with_clip_rect(
            Rect::from_min_max(pos2(view.min.x + num_w, head.min.y), head.max)
                .intersect(p.clip_rect()),
        );
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let mut x = x0;
        let mut hover_border = None;
        let mut cols_at: Vec<(usize, Rect)> = Vec::new();
        let names: Vec<String> = if self.header {
            self.table.row(0).iter().map(|c| c.to_string()).collect()
        } else {
            Vec::new()
        };
        for c in 0..self.table.cols {
            let w = self.widths[c] * scale;
            let r = Rect::from_min_size(pos2(x, head.min.y), vec2(w, head_h));
            if r.max.x >= view.min.x + num_w && r.min.x <= view.max.x {
                let name = names
                    .get(c)
                    .filter(|n| !n.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| t::files::column_n(c + 1).resolve());
                let mark = match self.sort {
                    Some((sc, false)) if sc == c => " ▲",
                    Some((sc, true)) if sc == c => " ▼",
                    _ => "",
                };
                let clip = hp.with_clip_rect(r.shrink2(vec2(6.0, 0.0)).intersect(hp.clip_rect()));
                clip.text_t(
                    pos2(r.min.x + 6.0, r.center().y),
                    Align2::LEFT_CENTER,
                    Text::data(format!("{name}{mark}")),
                    bold.clone(),
                    ui::STRONG.c(),
                );
                hp.line_segment(
                    [
                        pos2(r.max.x - 0.5, r.min.y + 4.0),
                        pos2(r.max.x - 0.5, r.max.y - 4.0),
                    ],
                    Stroke::new(1.0, ui::LINE),
                );
                let border = Rect::from_center_size(pos2(r.max.x, r.center().y), vec2(8.0, head_h));
                if pointer.is_some_and(|p| border.contains(p)) {
                    hover_border = Some(c);
                }
                cols_at.push((c, r));
            }
            x += w;
        }
        // Column resizing.
        // One widget for the header: a click sorts by the column under the pointer, dragging a
        // border changes its width.
        let names_area = Rect::from_min_max(pos2(view.min.x + num_w, head.min.y), head.max);
        let drag = ui.interact(names_area, id.with("head"), Sense::click_and_drag());
        if drag.clicked()
            && hover_border.is_none()
            && let Some(pos) = drag.interact_pointer_pos()
            && let Some(&(c, _)) = cols_at.iter().find(|(_, r)| r.contains(pos))
        {
            self.sort = match self.sort {
                Some((sc, false)) if sc == c => Some((c, true)),
                Some((sc, true)) if sc == c => None,
                _ => Some((c, false)),
            };
        }
        let drag = if hover_border.is_none() && self.resize.is_none() {
            drag.on_hover_t(t::files::head_tip())
        } else {
            drag
        };
        if hover_border.is_some() || self.resize.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if drag.drag_started()
            && let (Some(c), Some(pos)) = (hover_border, drag.interact_pointer_pos())
        {
            self.resize = Some((c, pos.x, self.widths[c]));
        }
        if let Some((c, start, w0)) = self.resize
            && let Some(pos) = drag.interact_pointer_pos()
        {
            self.widths[c] = (w0 + (pos.x - start) / scale).max(MIN_COL);
        }
        if drag.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
            self.resize = None;
        }
        let corner = Rect::from_min_size(head.min, vec2(num_w, head_h));
        p.rect_filled(corner, 0.0, ui::PANEL.c());
        p.text_t(
            corner.center(),
            Align2::CENTER_CENTER,
            Text::data("#"),
            font.clone(),
            ui::MUTED.c(),
        );

        // Status line.
        p.rect_filled(status, 0.0, ui::PANEL.c());
        let data = self
            .table
            .records()
            .saturating_sub(usize::from(self.header));
        let mut segs = vec![
            t::files::rows(data, thousands(data)).resolve(),
            t::files::columns(self.table.cols, thousands(self.table.cols)).resolve(),
            t::files::delimiter(delimiter_name(self.table.delim)).resolve(),
        ];
        // Filter result and "busy" matter more than the delimiter: they come first.
        if !self.want().filter.is_empty() {
            segs.insert(1, t::files::filtered(thousands(n)).resolve());
        }
        if self.busy() {
            segs.insert(1, t::files::sorting().resolve());
        }
        crate::view::status::paint(
            ui,
            &p,
            status,
            id.with("status"),
            8.0,
            &segs,
            "  ·  ",
            "",
            false,
            FontId::proportional(12.0),
            FontId::proportional(12.0),
            ui::DIM.c(),
        );
    }
}

/// Widths from the first and last rows (characters times an average width), within limits.
fn initial_widths(t: &Table, header: bool) -> Vec<f32> {
    let mut w = vec![0usize; t.cols];
    // The first and the last rows (numbers grow towards the end).
    let n = t.records();
    for i in (0..n.min(200)).chain(n.saturating_sub(200).max(200)..n) {
        for (c, f) in t.row(i).iter().enumerate().take(t.cols) {
            let len = f.lines().next().unwrap_or_default().chars().count();
            w[c] = w[c].max(if i == 0 && header { len + 2 } else { len });
        }
    }
    w.into_iter()
        .map(|n| (n as f32 * 7.5 + 16.0).clamp(48.0, 360.0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_separator() {
        use tangram_i18n::Lang;
        assert_eq!(thousands(0).resolve_in(Lang::De), "0");
        assert_eq!(thousands(999).resolve_in(Lang::De), "999");
        assert_eq!(thousands(1000).resolve_in(Lang::De), "1.000");
        assert_eq!(thousands(1_000_001).resolve_in(Lang::De), "1.000.001");
        assert_eq!(thousands(1_234_567).resolve_in(Lang::En), "1,234,567");
    }

    #[test]
    fn counts_in_the_status_line_are_grouped() {
        use tangram_i18n::Lang;
        let rows = t::files::rows(1234, thousands(1234));
        assert_eq!(rows.resolve_in(Lang::De), "1.234 Zeilen");
        assert_eq!(rows.resolve_in(Lang::En), "1,234 rows");
        let one = t::files::columns(1, thousands(1));
        assert_eq!(one.resolve_in(Lang::En), "1 column");
    }

    #[test]
    fn widths_follow_content() {
        let t = Table::parse(Arc::from("kurz;eine lange Überschrift\na;b\n"), None, false);
        let w = initial_widths(&t, true);
        assert_eq!(w.len(), 2);
        assert!(w[1] > w[0]);
        assert!(w.iter().all(|x| (48.0..=360.0).contains(x)));
    }
}
