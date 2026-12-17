//! The third-party notices of the About dialog: the Markdown text is parsed by the parser of the
//! Markdown preview (`view::files::markdown`) and drawn as selectable egui labels, so that Ctrl+C
//! copies the selection (the preview paints galleys itself and has no selection). Only the rows in view are
//! built, as the text has thousands of lines; no network access (links are shown as text).

use std::ops::Range;

use eframe::egui::{
    self, Color32, FontFamily, FontId, Stroke, TextFormat, Ui, text::LayoutJob, vec2,
};
use tangram_fs::PathStyle;

use crate::view::files::markdown::{self, Block, Inline, Style};

/// One drawn row (a block, or a part of a block).
#[derive(Debug, PartialEq)]
enum Row {
    /// Paragraph, heading or list item text. `scale`: font size relative to the body text.
    Text {
        inline: Inline,
        marker: String,
        scale: f32,
        strong: bool,
        indent: f32,
    },
    /// Code block (one label, monospace).
    Code {
        text: String,
        indent: f32,
    },
    /// Table row; `fracs`: share of the width of each column.
    Table {
        cells: Vec<Inline>,
        header: bool,
        fracs: Vec<f32>,
    },
    Rule,
}

const BODY: f32 = 12.0;
const GAP: f32 = 5.0;
const INDENT: f32 = 16.0;

/// A parsed notices text with the measured heights of its rows.
pub(crate) struct AboutDoc {
    rows: Vec<Row>,
    /// Height of each row including the gap below it (estimated until the row was drawn).
    heights: Vec<f32>,
    /// Width the heights were measured for.
    width: f32,
}

impl AboutDoc {
    pub(crate) fn parse(text: &str) -> Self {
        let doc = markdown::parse(text, "", PathStyle::host(), false);
        let mut rows = Vec::new();
        flatten(doc.blocks, 0.0, None, &mut rows);
        let heights = rows.iter().map(|r| estimate(r, 500.0)).collect();
        Self {
            rows,
            heights,
            width: 0.0,
        }
    }

    /// Draws the rows in view into a vertical scroll area of at most `max_height`.
    pub(crate) fn show(&mut self, ui: &mut Ui, max_height: f32) {
        let width = ui.available_width();
        if (width - self.width).abs() > 1.0 {
            // Wrapping changed: the estimates are better than old measurements.
            self.width = width;
            for (h, r) in self.heights.iter_mut().zip(&self.rows) {
                *h = estimate(r, width);
            }
        }
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .auto_shrink([false, true])
            .show_viewport(ui, |ui, view| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut y = 0.0;
                let mut i = 0;
                while i < self.rows.len() && y + self.heights[i] < view.min.y {
                    y += self.heights[i];
                    i += 1;
                }
                ui.add_space(y);
                while i < self.rows.len() && y < view.max.y {
                    let top = ui.cursor().min.y;
                    draw(ui, &self.rows[i]);
                    let h = ui.cursor().min.y - top + GAP;
                    ui.add_space(GAP);
                    // A row drawn before keeps its measured height.
                    self.heights[i] = h;
                    y += h;
                    i += 1;
                }
                let rest: f32 = self.heights[i.min(self.heights.len())..].iter().sum();
                ui.add_space(rest);
            });
    }
}

/// Rough height of a row for the part of the scroll area that is not drawn.
fn estimate(row: &Row, width: f32) -> f32 {
    let chars_per_line = (width / (BODY * 0.55)).max(10.0);
    let lines = |s: &str| -> f32 {
        s.split('\n')
            .map(|l| (l.chars().count() as f32 / chars_per_line).ceil().max(1.0))
            .sum()
    };
    GAP + match row {
        Row::Text { inline, scale, .. } => lines(&inline.text) * BODY * 1.3 * scale,
        Row::Code { text, .. } => lines(text) * BODY * 1.25 + 8.0,
        Row::Table { cells, fracs, .. } => {
            cells
                .iter()
                .zip(fracs)
                .map(|(c, f)| {
                    let per = (chars_per_line * f).max(4.0);
                    (c.text.chars().count() as f32 / per).ceil().max(1.0)
                })
                .fold(1.0, f32::max)
                .max(1.0)
                * BODY
                * 1.3
        }
        Row::Rule => 8.0,
    }
}

fn flatten(blocks: Vec<Block>, indent: f32, marker: Option<String>, out: &mut Vec<Row>) {
    let mut marker = marker;
    for b in blocks {
        match b {
            Block::Heading(level, inline) => {
                let scale =
                    [1.7, 1.4, 1.2, 1.07, 1.0, 0.93][usize::from(level.saturating_sub(1)).min(5)];
                out.push(Row::Text {
                    inline,
                    marker: marker.take().unwrap_or_default(),
                    scale,
                    strong: true,
                    indent,
                });
            }
            Block::Para(inline) => out.push(Row::Text {
                inline,
                marker: marker.take().unwrap_or_default(),
                scale: 1.0,
                strong: false,
                indent,
            }),
            Block::Code { text, .. } => {
                if let Some(m) = marker.take() {
                    out.push(marker_row(m, indent));
                }
                out.push(Row::Code {
                    text: text.trim_end_matches('\n').to_owned(),
                    indent,
                });
            }
            Block::Quote(inner) => flatten(inner, indent + INDENT, marker.take(), out),
            Block::List { start, items } => {
                for (n, item) in items.into_iter().enumerate() {
                    let mark = match (item.task, start) {
                        (Some(true), _) => "[x] ".to_owned(),
                        (Some(false), _) => "[ ] ".to_owned(),
                        (None, Some(s)) => format!("{}. ", s + n as u64),
                        (None, None) => "\u{2022} ".to_owned(),
                    };
                    flatten(item.blocks, indent + INDENT, Some(mark), out);
                }
            }
            Block::Table { aligns, head, rows } => {
                let cols = aligns.len().max(head.len());
                let mut longest = vec![4usize; cols];
                for row in std::iter::once(&head).chain(rows.iter()) {
                    for (c, cell) in row.iter().enumerate().take(cols) {
                        longest[c] = longest[c].max(cell.text.chars().count().min(40));
                    }
                }
                let sum: usize = longest.iter().sum();
                let fracs: Vec<f32> = longest.iter().map(|&l| l as f32 / sum as f32).collect();
                out.push(Row::Table {
                    cells: head,
                    header: true,
                    fracs: fracs.clone(),
                });
                for cells in rows {
                    out.push(Row::Table {
                        cells,
                        header: false,
                        fracs: fracs.clone(),
                    });
                }
            }
            Block::Image { alt, .. } => out.push(Row::Text {
                inline: Inline {
                    runs: vec![markdown::Run {
                        range: 0..alt.len(),
                        style: Style::default(),
                    }],
                    text: alt,
                },
                marker: marker.take().unwrap_or_default(),
                scale: 1.0,
                strong: false,
                indent,
            }),
            Block::Rule => out.push(Row::Rule),
        }
    }
    if let Some(m) = marker {
        // An empty item.
        out.push(marker_row(m, indent));
    }
}

fn marker_row(marker: String, indent: f32) -> Row {
    Row::Text {
        inline: Inline::default(),
        marker,
        scale: 1.0,
        strong: false,
        indent,
    }
}

fn draw(ui: &mut Ui, row: &Row) {
    match row {
        Row::Text {
            inline,
            marker,
            scale,
            strong,
            indent,
        } => {
            ui.horizontal_top(|ui| {
                ui.add_space(*indent);
                ui.spacing_mut().item_spacing.x = 0.0;
                let job = job(ui, inline, marker, BODY * scale, *strong);
                ui.add(tangram_i18n_egui::label_job(job).wrap());
            });
        }
        Row::Code { text, indent } => {
            ui.horizontal_top(|ui| {
                ui.add_space(*indent);
                egui::Frame::new()
                    .fill(ui.visuals().code.bg_color)
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let mut job = LayoutJob::default();
                        let format = TextFormat::simple(
                            FontId::new(BODY * 0.92, FontFamily::Monospace),
                            ui.visuals().text_color(),
                        );
                        tangram_i18n_egui::append_data(&mut job, text, 0.0, format);
                        // Wrapped: a long line of a license text must not widen the dialog.
                        ui.add(tangram_i18n_egui::label_job(job).wrap());
                    });
            });
        }
        Row::Table {
            cells,
            header,
            fracs,
        } => {
            let gap = 8.0;
            let avail = ui.available_width() - gap * fracs.len().saturating_sub(1) as f32;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (c, f) in fracs.iter().enumerate() {
                    let w = (avail * f).max(20.0);
                    ui.allocate_ui_with_layout(
                        vec2(w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(w);
                            if let Some(cell) = cells.get(c) {
                                let job = job(ui, cell, "", BODY, *header);
                                ui.add(tangram_i18n_egui::label_job(job).wrap());
                            }
                        },
                    );
                }
            });
        }
        Row::Rule => {
            ui.add(egui::Separator::default().horizontal());
        }
    }
}

/// Layout of an inline text (bold = strong colour, code = monospace on a tinted background).
fn job(ui: &Ui, inline: &Inline, marker: &str, size: f32, strong: bool) -> LayoutJob {
    let v = ui.visuals();
    let base = if strong {
        v.strong_text_color()
    } else {
        v.text_color()
    };
    let mut job = LayoutJob::default();
    let fmt = |style: Style, link_color: Color32| {
        let mut f = TextFormat {
            font_id: FontId::new(
                if style.code { size * 0.92 } else { size },
                if style.code {
                    FontFamily::Monospace
                } else {
                    FontFamily::Proportional
                },
            ),
            color: if style.link.is_some() {
                link_color
            } else if style.bold {
                v.strong_text_color()
            } else {
                base
            },
            italics: style.italic,
            ..Default::default()
        };
        if style.code {
            f.background = v.code.bg_color;
        }
        if style.strike {
            f.strikethrough = Stroke::new(1.0, f.color);
        }
        if style.link.is_some() {
            f.underline = Stroke::new(1.0, f.color);
        }
        f
    };
    let link = v.hyperlink_color;
    if !marker.is_empty() {
        tangram_i18n_egui::append_data(&mut job, marker, 0.0, fmt(Style::default(), link));
    }
    for run in &inline.runs {
        let r: Range<usize> = run.range.clone();
        if let Some(s) = inline.text.get(r) {
            tangram_i18n_egui::append_data(&mut job, s, 0.0, fmt(run.style, link));
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_cover_headings_lists_tables_and_code() {
        let doc = AboutDoc::parse(
            "# Title\n\nText with `code` and [a link](https://example.invalid).\n\n\
             - one\n- two\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\n```text\nlicense\nbody\n```\n",
        );
        let kinds: Vec<&str> = doc
            .rows
            .iter()
            .map(|r| match r {
                Row::Text { marker, .. } if !marker.is_empty() => "item",
                Row::Text { .. } => "text",
                Row::Code { .. } => "code",
                Row::Table { .. } => "table",
                Row::Rule => "rule",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "text", "text", "item", "item", "table", "table", "table", "code"
            ]
        );
        assert_eq!(doc.heights.len(), doc.rows.len());
        assert!(doc.heights.iter().all(|h| *h > 0.0));
        match &doc.rows[7] {
            Row::Code { text, .. } => assert_eq!(text, "license\nbody"),
            r => panic!("{r:?}"),
        }
        match &doc.rows[4] {
            Row::Table { header, fracs, .. } => {
                assert!(*header);
                assert!((fracs.iter().sum::<f32>() - 1.0).abs() < 1e-4);
            }
            r => panic!("{r:?}"),
        }
    }

    /// The widest the notices ever drew while scrolling through all of them in a 400-point column.
    fn widest_with_max_width(text: &str, width: f32) -> f32 {
        let ctx = egui::Context::default();
        let mut doc = AboutDoc::parse(text);
        let mut widest = 0.0f32;
        for _ in 0..3 {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.set_max_width(width);
                // As in the dialog: a Modal sizes itself to what its content took.
                let before = ui.min_rect().width();
                doc.show(ui, 300.0);
                widest = widest.max(ui.min_rect().width().max(before));
            });
            out.textures_delta.clear();
        }
        widest
    }

    #[test]
    fn a_long_license_line_does_not_widen_the_dialog() {
        let long = "word ".repeat(400);
        let widest = widest_with_max_width(&format!("```text\n{long}\n```\n\nafter\n"), 400.0);
        assert!(widest <= 401.0, "{widest}");
        // A table cell with an unbreakable word and a paragraph likewise.
        let cell = "x".repeat(600);
        let widest = widest_with_max_width(
            &format!("| A | B |\n| --- | --- |\n| {cell} | y |\n\n{cell}\n"),
            400.0,
        );
        assert!(widest <= 401.0, "{widest}");
    }

    #[test]
    fn the_real_notices_parse_into_rows() {
        let doc = AboutDoc::parse(crate::menu::NOTICES);
        assert!(doc.rows.len() > 100);
        assert!(doc.rows.iter().any(|r| matches!(r, Row::Code { .. })));
        assert!(doc.rows.iter().any(|r| matches!(r, Row::Table { .. })));
    }
}
