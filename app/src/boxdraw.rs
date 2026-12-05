//! Box drawing (U+2500–U+257F) and block elements (U+2580–U+259F), drawn as geometry instead
//! of font glyphs, so lines and blocks fill the cell edge to edge and join seamlessly with
//! their neighbours (fonts often leave gaps or use other advances than the cell).
//!
//! Everything here works in whole physical pixels and is independent of the UI toolkit; the
//! renderer converts the [`Prim`]itives into egui shapes.

/// A cell in physical pixels: `[x0, x1) x [y0, y1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellPx {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl CellPx {
    fn w(&self) -> i32 {
        self.x1 - self.x0
    }
    fn h(&self) -> i32 {
        self.y1 - self.y0
    }
}

/// A drawing primitive in physical pixels.
#[derive(Debug, Clone, PartialEq)]
pub enum Prim {
    /// Filled rectangle `[x0, x1) x [y0, y1)` in the text colour with `alpha` (255 = opaque,
    /// less for the shade characters).
    Rect {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        alpha: u8,
    },
    /// A polyline (rounded corners, diagonals) with the given stroke width.
    Line { points: Vec<(f32, f32)>, width: f32 },
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Prim {
    Prim::Rect {
        x0,
        y0,
        x1,
        y1,
        alpha: 255,
    }
}

/// Whether `c` is drawn by this module.
pub fn is_box_char(c: char) -> bool {
    ('\u{2500}'..='\u{259F}').contains(&c)
}

/// Width of a light line for a cell of `cell_w` physical pixels.
pub fn light_width(cell_w: f32) -> i32 {
    ((cell_w / 8.0).round() as i32).max(1)
}

fn heavy_width(light: i32) -> i32 {
    light * 2
}

/// Arms of the line characters U+2500..U+257F, as `"URDL"` weights
/// (0 none, 1 light, 2 heavy, 3 double). Empty = special shape (dashes, arcs, diagonals).
#[rustfmt::skip]
const ARMS: [&str; 128] = [
    // 2500
    "0101", "0202", "1010", "2020", "", "", "", "", "", "", "", "", "0110", "0210", "0120", "0220",
    // 2510
    "0011", "0012", "0021", "0022", "1100", "1200", "2100", "2200",
    "1001", "1002", "2001", "2002", "1110", "1210", "2110", "1120",
    // 2520
    "2120", "2210", "1220", "2220", "1011", "1012", "2011", "1021",
    "2021", "2012", "1022", "2022", "0111", "0112", "0211", "0212",
    // 2530
    "0121", "0122", "0221", "0222", "1101", "1102", "1201", "1202",
    "2101", "2102", "2201", "2202", "1111", "1112", "1211", "1212",
    // 2540
    "2111", "1121", "2121", "2112", "2211", "1122", "1221", "2212",
    "1222", "2122", "2221", "2222", "", "", "", "",
    // 2550
    "0303", "3030", "0310", "0130", "0330", "0013", "0031", "0033",
    "1300", "3100", "3300", "1003", "3001", "3003", "1310", "3130",
    // 2560
    "3330", "1013", "3031", "3033", "0313", "0131", "0333", "1303",
    "3101", "3303", "1313", "3131", "3333", "", "", "",
    // 2570
    "", "", "", "", "0001", "1000", "0100", "0010",
    "0002", "2000", "0200", "0020", "0201", "1020", "0102", "2010",
];

/// Arm weights `[up, right, down, left]` of a line character, `None` for other characters.
pub fn arms(c: char) -> Option<[u8; 4]> {
    let i = (c as u32).checked_sub(0x2500)? as usize;
    let s = ARMS.get(i)?;
    if s.len() != 4 {
        return None;
    }
    let mut out = [0u8; 4];
    for (o, b) in out.iter_mut().zip(s.bytes()) {
        *o = b - b'0';
    }
    Some(out)
}

/// `[c - t/2, c - t/2 + t)`: a line of thickness `t` centred on pixel `c`.
fn span(c: i32, t: i32) -> (i32, i32) {
    let a = c - t / 2;
    (a, a + t)
}

/// Geometry shared by all arms of one cell.
struct Ctx {
    light: i32,
    /// Offset of the two lines of a double line from the centre.
    d: i32,
}

impl Ctx {
    fn thick(&self, w: u8) -> i32 {
        if w == 2 {
            heavy_width(self.light)
        } else {
            self.light
        }
    }

    /// Edges `(lo, hi)` across which a perpendicular arm of weight `w`, centred on `c`, is drawn.
    fn edges(&self, w: u8, c: i32) -> (i32, i32) {
        if w == 3 {
            (
                span(c - self.d, self.light).0,
                span(c + self.d, self.light).1,
            )
        } else {
            span(c, self.thick(w))
        }
    }

    /// Where a single/heavy arm ends at the centre (coordinate along its own axis).
    /// `plus` = the arm lies on the positive side (right/down). `perp` = weights of the two
    /// perpendicular arms, `opposite` = weight of the arm on the other side.
    fn single_inner(&self, plus: bool, c: i32, perp: [u8; 2], opposite: u8) -> i32 {
        let present: Vec<u8> = perp.iter().copied().filter(|&w| w > 0).collect();
        if present.is_empty() {
            return c;
        }
        let lo = present
            .iter()
            .map(|&w| self.edges(w, c).0)
            .min()
            .unwrap_or(c);
        let hi = present
            .iter()
            .map(|&w| self.edges(w, c).1)
            .max()
            .unwrap_or(c);
        let double = present.contains(&3);
        let tee = opposite == 0 && present.len() == 2;
        if double && tee {
            // A tee onto a double line stops at the near line (e.g. U+2564).
            if plus {
                span(c + self.d, self.light).0
            } else {
                span(c - self.d, self.light).1
            }
        } else if plus {
            lo
        } else {
            hi
        }
    }

    /// Where one of the two lines of a double arm ends at the centre. `line_plus` = the line on
    /// the positive side across the arm; `perp_minus`/`perp_plus` = perpendicular arm weights.
    fn double_inner(
        &self,
        plus: bool,
        line_plus: bool,
        c: i32,
        perp_minus: u8,
        perp_plus: u8,
    ) -> i32 {
        let (p, q) = if line_plus {
            (perp_plus, perp_minus)
        } else {
            (perp_minus, perp_plus)
        };
        // Edge of a perpendicular structure nearest to (`near`) or farthest from the arm.
        let edge = |w: u8, near: bool| -> i32 {
            if w == 3 {
                let line = if near == plus { c + self.d } else { c - self.d };
                let (a, b) = span(line, self.light);
                if plus { a } else { b }
            } else {
                let (a, b) = span(c, self.thick(w));
                if plus { a } else { b }
            }
        };
        if p > 0 {
            // Inner corner: stop at the perpendicular line on this side.
            edge(p, true)
        } else if q > 0 {
            // Outer corner: run on to the far perpendicular line.
            edge(q, false)
        } else {
            c
        }
    }
}

/// Primitives for the arms of a line character.
fn arm_prims(a: [u8; 4], cell: CellPx, light: i32) -> Vec<Prim> {
    let [up, right, down, left] = a;
    let ctx = Ctx { light, d: light };
    let cx = cell.x0 + cell.w() / 2;
    let cy = cell.y0 + cell.h() / 2;
    let mut out = Vec::new();

    // Horizontal arms: along x, perpendicular arms are up (-) and down (+).
    for (w, plus, opposite) in [(right, true, left), (left, false, right)] {
        if w == 0 {
            continue;
        }
        if w == 3 {
            for line_plus in [false, true] {
                let inner = ctx.double_inner(plus, line_plus, cx, up, down);
                let y = if line_plus { cy + ctx.d } else { cy - ctx.d };
                let (y0, y1) = span(y, light);
                let (x0, x1) = if plus {
                    (inner, cell.x1)
                } else {
                    (cell.x0, inner)
                };
                out.push(rect(x0, y0, x1, y1));
            }
        } else {
            let inner = ctx.single_inner(plus, cx, [up, down], opposite);
            let (y0, y1) = span(cy, ctx.thick(w));
            let (x0, x1) = if plus {
                (inner, cell.x1)
            } else {
                (cell.x0, inner)
            };
            out.push(rect(x0, y0, x1, y1));
        }
    }
    // Vertical arms: along y, perpendicular arms are left (-) and right (+).
    for (w, plus, opposite) in [(down, true, up), (up, false, down)] {
        if w == 0 {
            continue;
        }
        if w == 3 {
            for line_plus in [false, true] {
                let inner = ctx.double_inner(plus, line_plus, cy, left, right);
                let x = if line_plus { cx + ctx.d } else { cx - ctx.d };
                let (x0, x1) = span(x, light);
                let (y0, y1) = if plus {
                    (inner, cell.y1)
                } else {
                    (cell.y0, inner)
                };
                out.push(rect(x0, y0, x1, y1));
            }
        } else {
            let inner = ctx.single_inner(plus, cy, [left, right], opposite);
            let (x0, x1) = span(cx, ctx.thick(w));
            let (y0, y1) = if plus {
                (inner, cell.y1)
            } else {
                (cell.y0, inner)
            };
            out.push(rect(x0, y0, x1, y1));
        }
    }
    out.retain(|p| match p {
        Prim::Rect { x0, y0, x1, y1, .. } => x1 > x0 && y1 > y0,
        Prim::Line { .. } => true,
    });
    out
}

/// Dashed line: `n` dashes, horizontal or vertical.
fn dashes(cell: CellPx, light: i32, heavy: bool, horizontal: bool, n: i32) -> Vec<Prim> {
    let t = if heavy { heavy_width(light) } else { light };
    let cx = cell.x0 + cell.w() / 2;
    let cy = cell.y0 + cell.h() / 2;
    let len = if horizontal { cell.w() } else { cell.h() };
    let start = if horizontal { cell.x0 } else { cell.y0 };
    let seg = len as f32 / n as f32;
    let gap = (seg / 3.0).round().max(1.0);
    (0..n)
        .filter_map(|i| {
            let a = start + (i as f32 * seg + gap / 2.0).round() as i32;
            let b = start + ((i + 1) as f32 * seg - gap / 2.0).round() as i32;
            (b > a).then(|| {
                if horizontal {
                    let (y0, y1) = span(cy, t);
                    rect(a, y0, b, y1)
                } else {
                    let (x0, x1) = span(cx, t);
                    rect(x0, a, x1, b)
                }
            })
        })
        .collect()
}

/// Rounded corner (U+256D..U+2570): `dx`/`dy` = direction of the two arms (+1 right/down).
fn arc(cell: CellPx, light: i32, dx: i32, dy: i32) -> Vec<Prim> {
    let (ax0, ax1) = span(cell.x0 + cell.w() / 2, light);
    let (ay0, ay1) = span(cell.y0 + cell.h() / 2, light);
    // Centre of the light line in float pixels.
    let cx = (ax0 + ax1) as f32 / 2.0;
    let cy = (ay0 + ay1) as f32 / 2.0;
    let r = (cell.w().min(cell.h()) as f32 / 2.0).max(1.0);
    let (ox, oy) = (cx + dx as f32 * r, cy + dy as f32 * r); // arc centre
    let end_x = if dx > 0 {
        cell.x1 as f32
    } else {
        cell.x0 as f32
    };
    let end_y = if dy > 0 {
        cell.y1 as f32
    } else {
        cell.y0 as f32
    };
    let mut points = vec![(cx, end_y), (cx, oy)];
    const STEPS: usize = 8;
    for i in 1..STEPS {
        let a = std::f32::consts::FRAC_PI_2 * i as f32 / STEPS as f32;
        // From (cx, oy) to (ox, cy) around (ox, oy).
        points.push((ox - dx as f32 * r * a.cos(), oy - dy as f32 * r * a.sin()));
    }
    points.push((ox, cy));
    points.push((end_x, cy));
    vec![Prim::Line {
        points,
        width: light as f32,
    }]
}

/// Block element (U+2580..U+259F): rectangles as fractions of the cell.
fn block(c: char, cell: CellPx) -> Vec<Prim> {
    let fx = |f: f32| cell.x0 + (cell.w() as f32 * f).round() as i32;
    let fy = |f: f32| cell.y0 + (cell.h() as f32 * f).round() as i32;
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| rect(fx(x0), fy(y0), fx(x1), fy(y1));
    let shade = |alpha: u8| Prim::Rect {
        x0: cell.x0,
        y0: cell.y0,
        x1: cell.x1,
        y1: cell.y1,
        alpha,
    };
    let n = c as u32;
    match n {
        0x2580 => vec![r(0.0, 0.0, 1.0, 0.5)],
        // Lower 1/8 .. 7/8 and full block.
        0x2581..=0x2588 => {
            let eighths = (n - 0x2580) as f32;
            vec![r(0.0, 1.0 - eighths / 8.0, 1.0, 1.0)]
        }
        // Left 7/8 .. 1/8.
        0x2589..=0x258F => {
            let eighths = (0x2590 - n) as f32;
            vec![r(0.0, 0.0, eighths / 8.0, 1.0)]
        }
        0x2590 => vec![r(0.5, 0.0, 1.0, 1.0)],
        0x2591 => vec![shade(64)],
        0x2592 => vec![shade(128)],
        0x2593 => vec![shade(192)],
        0x2594 => vec![r(0.0, 0.0, 1.0, 0.125)],
        0x2595 => vec![r(0.875, 0.0, 1.0, 1.0)],
        _ => {
            // Quadrants: bits upper-left, upper-right, lower-left, lower-right.
            let bits: u8 = match n {
                0x2596 => 0b0010,
                0x2597 => 0b0001,
                0x2598 => 0b1000,
                0x2599 => 0b1011,
                0x259A => 0b1001,
                0x259B => 0b1110,
                0x259C => 0b1101,
                0x259D => 0b0100,
                0x259E => 0b0110,
                0x259F => 0b0111,
                _ => 0,
            };
            let mut v = Vec::new();
            if bits & 0b1000 != 0 {
                v.push(r(0.0, 0.0, 0.5, 0.5));
            }
            if bits & 0b0100 != 0 {
                v.push(r(0.5, 0.0, 1.0, 0.5));
            }
            if bits & 0b0010 != 0 {
                v.push(r(0.0, 0.5, 0.5, 1.0));
            }
            if bits & 0b0001 != 0 {
                v.push(r(0.5, 0.5, 1.0, 1.0));
            }
            v
        }
    }
}

/// The primitives for `c` in `cell` with light lines `light` pixels wide, or `None` if `c` is
/// not a box drawing / block element character.
pub fn shapes(c: char, cell: CellPx, light: i32) -> Option<Vec<Prim>> {
    if !is_box_char(c) || cell.w() <= 0 || cell.h() <= 0 {
        return None;
    }
    let light = light.max(1);
    if let Some(a) = arms(c) {
        return Some(arm_prims(a, cell, light));
    }
    let n = c as u32;
    Some(match n {
        0x2504 => dashes(cell, light, false, true, 3),
        0x2505 => dashes(cell, light, true, true, 3),
        0x2506 => dashes(cell, light, false, false, 3),
        0x2507 => dashes(cell, light, true, false, 3),
        0x2508 => dashes(cell, light, false, true, 4),
        0x2509 => dashes(cell, light, true, true, 4),
        0x250A => dashes(cell, light, false, false, 4),
        0x250B => dashes(cell, light, true, false, 4),
        0x254C => dashes(cell, light, false, true, 2),
        0x254D => dashes(cell, light, true, true, 2),
        0x254E => dashes(cell, light, false, false, 2),
        0x254F => dashes(cell, light, true, false, 2),
        0x256D => arc(cell, light, 1, 1),
        0x256E => arc(cell, light, -1, 1),
        0x256F => arc(cell, light, -1, -1),
        0x2570 => arc(cell, light, 1, -1),
        0x2571..=0x2573 => {
            let (x0, y0, x1, y1) = (
                cell.x0 as f32,
                cell.y0 as f32,
                cell.x1 as f32,
                cell.y1 as f32,
            );
            let width = light as f32;
            let mut v = Vec::new();
            if n != 0x2572 {
                v.push(Prim::Line {
                    points: vec![(x1, y0), (x0, y1)],
                    width,
                });
            }
            if n != 0x2571 {
                v.push(Prim::Line {
                    points: vec![(x0, y0), (x1, y1)],
                    width,
                });
            }
            v
        }
        0x2580..=0x259F => block(c, cell),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: CellPx = CellPx {
        x0: 10,
        y0: 20,
        x1: 19,
        y1: 37,
    }; // 9 x 17 px

    fn rects(c: char, light: i32) -> Vec<(i32, i32, i32, i32)> {
        shapes(c, CELL, light)
            .unwrap()
            .into_iter()
            .filter_map(|p| match p {
                Prim::Rect { x0, y0, x1, y1, .. } => Some((x0, y0, x1, y1)),
                Prim::Line { .. } => None,
            })
            .collect()
    }

    /// Union of all rects as a set of pixels.
    fn pixels(c: char, light: i32) -> std::collections::BTreeSet<(i32, i32)> {
        let mut s = std::collections::BTreeSet::new();
        for (x0, y0, x1, y1) in rects(c, light) {
            for x in x0..x1 {
                for y in y0..y1 {
                    s.insert((x, y));
                }
            }
        }
        s
    }

    #[test]
    fn range_and_table() {
        assert!(is_box_char('─') && is_box_char('▟') && !is_box_char('a'));
        assert!(shapes('a', CELL, 1).is_none());
        assert_eq!(arms('─'), Some([0, 1, 0, 1]));
        assert_eq!(arms('┼'), Some([1, 1, 1, 1]));
        assert_eq!(arms('╋'), Some([2, 2, 2, 2]));
        assert_eq!(arms('╔'), Some([0, 3, 3, 0]));
        assert_eq!(arms('╿'), Some([2, 0, 1, 0]));
        assert_eq!(arms('┄'), None);
        // Every code point in the range yields something.
        for n in 0x2500..=0x259F_u32 {
            let c = char::from_u32(n).unwrap();
            let s = shapes(c, CELL, 1).unwrap();
            assert!(!s.is_empty(), "U+{n:04X} has no shapes");
        }
    }

    #[test]
    fn lines_span_the_whole_cell_without_gaps() {
        // Horizontal: every column of the cell is covered on the centre row.
        let h = pixels('─', 1);
        let cy = CELL.y0 + CELL.h() / 2;
        assert!((CELL.x0..CELL.x1).all(|x| h.contains(&(x, cy))));
        assert_eq!(h.len() as i32, CELL.w()); // exactly one pixel thick
        // Vertical: every row covered on the centre column.
        let v = pixels('│', 1);
        let cx = CELL.x0 + CELL.w() / 2;
        assert!((CELL.y0..CELL.y1).all(|y| v.contains(&(cx, y))));
        // Heavy is twice as thick.
        assert_eq!(pixels('━', 1).len() as i32, 2 * CELL.w());
        // Cross: both lines complete.
        let x = pixels('┼', 1);
        assert!((CELL.x0..CELL.x1).all(|x0| x.contains(&(x0, cy))));
        assert!((CELL.y0..CELL.y1).all(|y| x.contains(&(cx, y))));
    }

    #[test]
    fn corners_join_and_stay_inside() {
        let p = pixels('┌', 1);
        let cx = CELL.x0 + CELL.w() / 2;
        let cy = CELL.y0 + CELL.h() / 2;
        assert!(p.contains(&(cx, cy)));
        assert!(p.contains(&(CELL.x1 - 1, cy)));
        assert!(p.contains(&(cx, CELL.y1 - 1)));
        assert!(!p.contains(&(CELL.x0, cy)));
        assert!(!p.contains(&(cx, CELL.y0)));
        for c in ['┌', '╬', '╔', '╤', '▟', '█'] {
            for (x, y) in pixels(c, 2) {
                assert!(
                    (CELL.x0..CELL.x1).contains(&x) && (CELL.y0..CELL.y1).contains(&y),
                    "{c} leaves the cell at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn double_lines() {
        let cy = CELL.y0 + CELL.h() / 2;
        let cx = CELL.x0 + CELL.w() / 2;
        // Two parallel lines with a one-pixel gap, each over the full width.
        let p = pixels('═', 1);
        for x in CELL.x0..CELL.x1 {
            assert!(p.contains(&(x, cy - 1)) && p.contains(&(x, cy + 1)));
            assert!(!p.contains(&(x, cy)));
        }
        // ╔: outer corner at (cx-1, cy-1), inner corner at (cx+1, cy+1), nothing at the centre.
        let p = pixels('╔', 1);
        assert!(p.contains(&(cx - 1, cy - 1)));
        assert!(p.contains(&(cx + 1, cy + 1)));
        assert!(!p.contains(&(cx, cy)));
        assert!(!p.contains(&(cx - 2, cy - 1)));
        assert!(p.contains(&(CELL.x1 - 1, cy - 1)) && p.contains(&(CELL.x1 - 1, cy + 1)));
        assert!(p.contains(&(cx - 1, CELL.y1 - 1)) && p.contains(&(cx + 1, CELL.y1 - 1)));
        // ╤: the single line down starts at the lower double line, the gap stays open.
        let p = pixels('╤', 1);
        assert!(p.contains(&(cx, cy + 1)));
        assert!(!p.contains(&(cx, cy)));
        // ╪: the single vertical crosses both lines.
        let p = pixels('╪', 1);
        assert!((CELL.y0..CELL.y1).all(|y| p.contains(&(cx, y))));
    }

    #[test]
    fn block_elements() {
        assert_eq!(rects('█', 1), vec![(10, 20, 19, 37)]);
        assert_eq!(rects('▀', 1), vec![(10, 20, 19, 29)]); // 17 * 0.5 = 8.5 -> 9
        assert_eq!(rects('▄', 1), vec![(10, 29, 19, 37)]);
        // Upper and lower half meet without gap or overlap.
        assert_eq!(
            pixels('▀', 1).len() + pixels('▄', 1).len(),
            pixels('█', 1).len()
        );
        assert_eq!(rects('▌', 1), vec![(10, 20, 15, 37)]);
        assert_eq!(rects('▐', 1), vec![(15, 20, 19, 37)]);
        assert_eq!(rects('▁', 1), vec![(10, 35, 19, 37)]);
        assert_eq!(rects('▏', 1), vec![(10, 20, 11, 37)]);
        assert_eq!(
            pixels('▚', 1).len() + pixels('▞', 1).len(),
            pixels('█', 1).len()
        );
        match &shapes('▒', CELL, 1).unwrap()[0] {
            Prim::Rect { alpha, .. } => assert_eq!(*alpha, 128),
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn dashes_arcs_diagonals() {
        assert_eq!(rects('┄', 1).len(), 3);
        assert_eq!(rects('┊', 1).len(), 4);
        assert_eq!(rects('╌', 1).len(), 2);
        let Some(Prim::Line { points, .. }) = shapes('╭', CELL, 1).map(|v| v[0].clone()) else {
            panic!("arc expected");
        };
        // Starts at the bottom edge, ends at the right edge.
        assert_eq!(points.first().map(|p| p.1), Some(CELL.y1 as f32));
        assert_eq!(points.last().map(|p| p.0), Some(CELL.x1 as f32));
        assert_eq!(shapes('╳', CELL, 1).map(|v| v.len()), Some(2));
    }

    #[test]
    fn line_width_scales() {
        assert_eq!(light_width(7.7), 1);
        assert_eq!(light_width(11.5), 1);
        assert_eq!(light_width(15.4), 2);
        assert_eq!(light_width(0.0), 1);
    }
}
