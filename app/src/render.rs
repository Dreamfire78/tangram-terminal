//! Draws a [`tangram_term::Snapshot`] with the egui painter.
//!
//! Text is drawn in runs: consecutive ASCII cells with the same colour and face become one
//! galley (egui caches galleys by content, so unchanged lines cost almost nothing). Other
//! characters (CJK, emoji, combining marks) are drawn one by one, centred in their 1 or 2
//! cells, so fallback fonts with other advances cannot shift the grid. Box drawing and block
//! elements are drawn as geometry ([`crate::boxdraw`]).

use eframe::egui::{Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2};
use tangram_i18n_egui::PainterText;
use tangram_term::{CellAttrs, CellPos, CursorShape, Rgb, Side, Snapshot, Underline};

use crate::boxdraw::{self, CellPx, Prim};
use crate::fonts;

/// Cell geometry in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub font_size: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    /// Own font of a connection ([`fonts::conn_family`]); `None`: the terminal font.
    pub font: Option<u8>,
}

impl Metrics {
    /// Grid size `(cols, rows)` that fits into `w` x `h` points (at least 2 x 1).
    pub fn grid_for(&self, w: f32, h: f32) -> (u16, u16) {
        let cols = (w / self.cell_w).floor().clamp(2.0, f32::from(u16::MAX)) as u16;
        let rows = (h / self.cell_h).floor().clamp(1.0, f32::from(u16::MAX)) as u16;
        (cols, rows)
    }

    /// Cell under `pos` (clamped to the grid) and the half of the cell it is in.
    pub fn cell_at(&self, origin: Pos2, pos: Pos2, cols: usize, rows: usize) -> (CellPos, Side) {
        let x = ((pos.x - origin.x) / self.cell_w).max(0.0);
        let y = ((pos.y - origin.y) / self.cell_h).max(0.0);
        let raw_col = x.floor() as usize;
        let col = raw_col.min(cols.saturating_sub(1));
        let line = (y.floor() as usize).min(rows.saturating_sub(1));
        let side = if raw_col >= cols || x.fract() >= 0.5 {
            Side::Right
        } else {
            Side::Left
        };
        (CellPos::new(line, col), side)
    }
}

/// How to draw the cursor this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorStyle {
    /// The block has keyboard focus (and the window too): filled cursor; otherwise hollow.
    pub focused: bool,
    /// Blink phase: `false` hides a blinking cursor.
    pub on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Face {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

impl Face {
    fn of(attrs: CellAttrs) -> Face {
        match (
            attrs.contains(CellAttrs::BOLD),
            attrs.contains(CellAttrs::ITALIC),
        ) {
            (false, false) => Face::Regular,
            (true, false) => Face::Bold,
            (false, true) => Face::Italic,
            (true, true) => Face::BoldItalic,
        }
    }

    fn font(self, size: f32, slot: Option<u8>) -> FontId {
        let style = match self {
            Face::Regular => fonts::Style::Regular,
            Face::Bold => fonts::Style::Bold,
            Face::Italic => fonts::Style::Italic,
            Face::BoldItalic => fonts::Style::BoldItalic,
        };
        FontId::new(size, fonts::family(slot, style))
    }
}

/// Converts a terminal colour.
pub fn c32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

/// Painting context for one terminal.
struct Ctx<'a> {
    painter: &'a Painter,
    origin: Pos2,
    m: &'a Metrics,
    ppp: f32,
    light: i32,
}

impl Ctx<'_> {
    fn cell_rect(&self, line: usize, col: usize, width: usize) -> Rect {
        Rect::from_min_size(
            pos2(
                self.origin.x + col as f32 * self.m.cell_w,
                self.origin.y + line as f32 * self.m.cell_h,
            ),
            vec2(self.m.cell_w * width as f32, self.m.cell_h),
        )
    }

    /// The cell in whole physical pixels; neighbouring cells share their edges exactly.
    fn cell_px(&self, line: usize, col: usize, width: usize) -> CellPx {
        let r = self.cell_rect(line, col, width);
        let p = |v: f32| (v * self.ppp).round() as i32;
        CellPx {
            x0: p(r.min.x),
            y0: p(r.min.y),
            x1: p(r.max.x),
            y1: p(r.max.y),
        }
    }

    fn px_rect(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        let s = 1.0 / self.ppp;
        Rect::from_min_max(
            pos2(x0 as f32 * s, y0 as f32 * s),
            pos2(x1 as f32 * s, y1 as f32 * s),
        )
    }

    /// Draws a box drawing / block element character; `false` if `c` is none.
    fn draw_box(&self, c: char, line: usize, col: usize, color: Color32) -> bool {
        let Some(prims) = boxdraw::shapes(c, self.cell_px(line, col, 1), self.light) else {
            return false;
        };
        let s = 1.0 / self.ppp;
        for p in prims {
            match p {
                Prim::Rect {
                    x0,
                    y0,
                    x1,
                    y1,
                    alpha,
                } => {
                    let color = if alpha == 255 {
                        color
                    } else {
                        color.gamma_multiply(f32::from(alpha) / 255.0)
                    };
                    self.painter
                        .rect_filled(self.px_rect(x0, y0, x1, y1), 0.0, color);
                }
                Prim::Line { points, width } => {
                    let pts = points.iter().map(|(x, y)| pos2(x * s, y * s)).collect();
                    self.painter
                        .add(Shape::line(pts, Stroke::new(width * s, color)));
                }
            }
        }
        true
    }

    /// Draws one character (cluster) centred in `r`.
    fn draw_single(&self, r: Rect, text: &str, face: Face, color: Color32) {
        // Terminal content: data.
        let galley =
            self.painter
                .layout_no_wrap_data(text, face.font(self.m.font_size, self.m.font), color);
        let size = galley.size();
        let pos = pos2(
            r.min.x + (r.width() - size.x) / 2.0,
            r.min.y + (r.height() - size.y) / 2.0,
        );
        self.painter.galley(pos, galley, color);
    }

    fn underline(&self, r: Rect, style: Underline, color: Color32) {
        let s = 1.0 / self.ppp;
        let t = self.light as f32 * s;
        let y = r.max.y - (self.m.cell_h * 0.1).max(t) - t / 2.0;
        let stroke = Stroke::new(t, color);
        match style {
            Underline::None => {}
            Underline::Single => {
                self.painter.hline(r.x_range(), y, stroke);
            }
            Underline::Double => {
                self.painter.hline(r.x_range(), y, stroke);
                self.painter.hline(r.x_range(), y - 2.0 * t, stroke);
            }
            Underline::Curly => {
                let amp = (self.m.cell_h * 0.06).max(t);
                let steps = 8;
                let pts = (0..=steps)
                    .map(|i| {
                        let f = i as f32 / steps as f32;
                        let phase = f * std::f32::consts::TAU;
                        pos2(r.min.x + r.width() * f, y - amp * phase.sin())
                    })
                    .collect();
                self.painter.add(Shape::line(pts, stroke));
            }
            Underline::Dotted | Underline::Dashed => {
                let (on, off) = if style == Underline::Dotted {
                    (t, t)
                } else {
                    (3.0 * t, 2.0 * t)
                };
                let mut x = r.min.x;
                while x < r.max.x {
                    let x1 = (x + on).min(r.max.x);
                    self.painter.hline(x..=x1, y, stroke);
                    x += on + off;
                }
            }
        }
    }
}

/// Whether a cell's text can go into an ASCII run.
fn is_simple(cell: &tangram_term::Cell) -> bool {
    cell.ch.is_ascii()
        && !cell.ch.is_ascii_control()
        && !cell.has_cluster()
        && !cell.attrs.contains(CellAttrs::WIDE)
}

/// Paints `snap` with its top-left cell at `origin` (snapped to pixels by the caller).
pub fn paint(
    painter: &Painter,
    origin: Pos2,
    snap: &Snapshot,
    m: &Metrics,
    ppp: f32,
    cursor: CursorStyle,
) {
    let ctx = Ctx {
        painter,
        origin,
        m,
        ppp,
        light: boxdraw::light_width(m.cell_w * ppp),
    };
    let cw = m.cell_w;
    let ch = m.cell_h;

    for line in 0..snap.lines {
        let row = snap.row(line);
        let y = origin.y + line as f32 * ch;

        // Backgrounds, merged into runs of equal colour.
        let mut col = 0;
        while col < row.len() {
            let Some(bg) = row[col].bg else {
                col += 1;
                continue;
            };
            let start = col;
            while col < row.len() && row[col].bg == Some(bg) {
                col += 1;
            }
            let r = Rect::from_min_max(
                pos2(origin.x + start as f32 * cw, y),
                pos2(origin.x + col as f32 * cw, y + ch),
            );
            painter.rect_filled(r, 0.0, c32(bg));
        }

        // Text.
        let mut run = String::new();
        let mut run_start = 0;
        let mut run_fg = Color32::WHITE;
        let mut run_face = Face::Regular;
        let flush = |run: &mut String, start: usize, fg: Color32, face: Face| {
            let text = run.trim_end();
            if !text.is_empty() {
                // Terminal content: data.
                let galley = painter.layout_no_wrap_data(text, face.font(m.font_size, m.font), fg);
                let gy = y + (ch - galley.size().y) / 2.0;
                painter.galley(pos2(origin.x + start as f32 * cw, gy), galley, fg);
            }
            run.clear();
        };
        for (col, cell) in row.iter().enumerate() {
            if cell.attrs.contains(CellAttrs::WIDE_SPACER) {
                continue;
            }
            let face = Face::of(cell.attrs);
            let fg = c32(cell.fg);
            let hidden = cell.attrs.contains(CellAttrs::HIDDEN);
            if is_simple(cell) {
                if cell.ch == ' ' || hidden {
                    if !run.is_empty() {
                        run.push(' ');
                    }
                    continue;
                }
                if !run.is_empty() && (fg != run_fg || face != run_face) {
                    flush(&mut run, run_start, run_fg, run_face);
                }
                if run.is_empty() {
                    run_start = col;
                    run_fg = fg;
                    run_face = face;
                }
                run.push(cell.ch);
            } else {
                flush(&mut run, run_start, run_fg, run_face);
                if cell.ch == '\0' || hidden {
                    continue;
                }
                if !cell.has_cluster() && ctx.draw_box(cell.ch, line, col, fg) {
                    continue;
                }
                let width = if cell.attrs.contains(CellAttrs::WIDE) {
                    2
                } else {
                    1
                };
                let text = snap.text(cell);
                // Unusual characters may need a substitute system font (loaded lazily).
                text.chars().for_each(crate::fontfallback::note_char);
                ctx.draw_single(ctx.cell_rect(line, col, width), &text, face, fg);
            }
        }
        flush(&mut run, run_start, run_fg, run_face);

        // Underline / strikeout.
        for (col, cell) in row.iter().enumerate() {
            if cell.underline == Underline::None && !cell.attrs.contains(CellAttrs::STRIKEOUT) {
                continue;
            }
            let r = ctx.cell_rect(line, col, 1);
            ctx.underline(r, cell.underline, c32(cell.underline_color));
            if cell.attrs.contains(CellAttrs::STRIKEOUT) {
                let t = ctx.light as f32 / ppp;
                painter.hline(r.x_range(), r.center().y, Stroke::new(t, c32(cell.fg)));
            }
        }
    }

    paint_cursor(&ctx, snap, cursor);
}

fn paint_cursor(ctx: &Ctx<'_>, snap: &Snapshot, style: CursorStyle) {
    let cur = snap.cursor;
    if !cur.visible {
        return;
    }
    let r = ctx.cell_rect(cur.line, cur.col, if cur.wide { 2 } else { 1 });
    let color = c32(snap.cursor_color);
    let px = 1.0 / ctx.ppp;
    let thick = (ctx.light as f32).max(2.0) * px;
    if !style.focused {
        ctx.painter.rect_stroke(
            r.shrink(px / 2.0),
            0.0,
            Stroke::new(px, color),
            StrokeKind::Inside,
        );
        return;
    }
    if cur.blinking && !style.on {
        return;
    }
    match cur.shape {
        CursorShape::Block => {
            ctx.painter.rect_filled(r, 0.0, color);
            if let Some(cell) = snap.cell(cur.line, cur.col)
                && !cell.is_blank()
                && !cell.attrs.contains(CellAttrs::HIDDEN)
            {
                let text = snap.text(cell);
                let bg = c32(snap.background);
                if !ctx.draw_box(cell.ch, cur.line, cur.col, bg) {
                    ctx.draw_single(r, &text, Face::of(cell.attrs), bg);
                }
            }
        }
        CursorShape::Beam => {
            ctx.painter.rect_filled(
                Rect::from_min_size(r.min, vec2(thick, r.height())),
                0.0,
                color,
            );
        }
        CursorShape::Underline => {
            ctx.painter.rect_filled(
                Rect::from_min_max(pos2(r.min.x, r.max.y - thick), r.max),
                0.0,
                color,
            );
        }
        CursorShape::HollowBlock => {
            ctx.painter.rect_stroke(
                r.shrink(px / 2.0),
                0.0,
                Stroke::new(px, color),
                StrokeKind::Inside,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_and_hit_test() {
        let m = Metrics {
            font_size: 14.0,
            cell_w: 8.0,
            cell_h: 16.0,
            font: None,
        };
        assert_eq!(m.grid_for(805.0, 330.0), (100, 20));
        assert_eq!(m.grid_for(1.0, 1.0), (2, 1));
        let o = pos2(10.0, 20.0);
        assert_eq!(
            m.cell_at(
                o,
                pos2(10.0 + 8.0 * 3.0 + 1.0, 20.0 + 16.0 * 2.0 + 1.0),
                100,
                20
            ),
            (CellPos::new(2, 3), Side::Left)
        );
        assert_eq!(
            m.cell_at(o, pos2(10.0 + 8.0 * 3.0 + 7.0, 21.0), 100, 20).1,
            Side::Right
        );
        // Clamped to the grid.
        assert_eq!(
            m.cell_at(o, pos2(5000.0, 5000.0), 100, 20),
            (CellPos::new(19, 99), Side::Right)
        );
        assert_eq!(
            m.cell_at(o, pos2(0.0, 0.0), 100, 20),
            (CellPos::new(0, 0), Side::Left)
        );
    }

    #[test]
    fn colour_conversion() {
        assert_eq!(c32(Rgb::new(1, 2, 3)), Color32::from_rgb(1, 2, 3));
    }
}
