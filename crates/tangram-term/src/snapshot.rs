//! [`Snapshot`]: a copy of the visible part of a terminal, ready to draw.
//!
//! Taking a snapshot holds the terminal lock only while copying; afterwards it
//! can be used without any lock. All colours are resolved (palette, 256-colour
//! table, application overrides, dim, inverse, hidden, selection).

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{self, NamedColor};

use crate::color::{Palette, Rgb};

/// Text attributes of a [`Cell`] (a small bit set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CellAttrs(u16);

impl CellAttrs {
    /// Bold.
    pub const BOLD: Self = Self(1);
    /// Italic.
    pub const ITALIC: Self = Self(1 << 1);
    /// Dim / faint (already applied to the foreground colour).
    pub const DIM: Self = Self(1 << 2);
    /// Struck through.
    pub const STRIKEOUT: Self = Self(1 << 3);
    /// Invisible text (foreground already equals background).
    pub const HIDDEN: Self = Self(1 << 4);
    /// Inverse video (colours already swapped).
    pub const INVERSE: Self = Self(1 << 5);
    /// First cell of a double-width character; the character covers this and
    /// the next cell.
    pub const WIDE: Self = Self(1 << 6);
    /// Second cell of a double-width character (or the placeholder at the end
    /// of a line before a wrapped wide character). Draw nothing here.
    pub const WIDE_SPACER: Self = Self(1 << 7);
    /// The cell is part of the selection (background already set).
    pub const SELECTED: Self = Self(1 << 8);

    /// No attribute.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Whether all bits of `other` are set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any bit of `other` is set.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Sets or clears the bits of `other`.
    pub fn set(&mut self, other: Self, on: bool) {
        if on {
            self.0 |= other.0;
        } else {
            self.0 &= !other.0;
        }
    }
}

impl std::ops::BitOr for CellAttrs {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Underline style of a [`Cell`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Underline {
    /// No underline.
    #[default]
    None,
    /// Single line.
    Single,
    /// Double line.
    Double,
    /// Wavy line.
    Curly,
    /// Dotted line.
    Dotted,
    /// Dashed line.
    Dashed,
}

/// One cell of a [`Snapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    /// The character (`' '` for empty cells). If the cell has combining
    /// characters, use [`Snapshot::text`] for the full cluster.
    pub ch: char,
    /// Text colour (dim/inverse/hidden applied).
    pub fg: Rgb,
    /// Background colour, `None` = the default background
    /// ([`Snapshot::background`]), which a renderer can skip.
    pub bg: Option<Rgb>,
    /// Attributes.
    pub attrs: CellAttrs,
    /// Underline style.
    pub underline: Underline,
    /// Underline colour (the text colour unless the application set one).
    pub underline_color: Rgb,
    /// Index+1 into the snapshot's cluster strings, 0 = none.
    extra: u32,
}

impl Cell {
    fn blank(fg: Rgb) -> Self {
        Self {
            ch: ' ',
            fg,
            bg: None,
            attrs: CellAttrs::empty(),
            underline: Underline::None,
            underline_color: fg,
            extra: 0,
        }
    }

    /// Whether the cell has combining (zero-width) characters.
    pub fn has_cluster(&self) -> bool {
        self.extra != 0
    }

    /// Whether nothing visible is drawn for the text of this cell.
    pub fn is_blank(&self) -> bool {
        (self.ch == ' ' || self.ch == '\0')
            && self.extra == 0
            && self.underline == Underline::None
            && !self.attrs.contains(CellAttrs::STRIKEOUT)
    }
}

/// Cursor shape requested by the application (DECSCUSR) or configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CursorShape {
    /// Filled block.
    #[default]
    Block,
    /// Underscore.
    Underline,
    /// Vertical bar.
    Beam,
    /// Outlined block (e.g. for an unfocused terminal).
    HollowBlock,
}

/// The cursor of a [`Snapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Visible line, 0 = top.
    pub line: usize,
    /// Column.
    pub col: usize,
    /// Shape.
    pub shape: CursorShape,
    /// Whether the cursor should blink.
    pub blinking: bool,
    /// `false` if the application hid the cursor or it is scrolled out of view.
    pub visible: bool,
    /// The cursor sits on a double-width character (draw it two cells wide).
    pub wide: bool,
}

/// The visible part of a terminal with resolved colours. Cells are stored row
/// by row (`lines * cols`).
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Number of columns.
    pub cols: usize,
    /// Number of visible lines.
    pub lines: usize,
    /// Cells, row-major.
    pub cells: Vec<Cell>,
    /// Default background (fill the whole area with it first).
    pub background: Rgb,
    /// Default foreground.
    pub foreground: Rgb,
    /// Cursor colour.
    pub cursor_color: Rgb,
    /// Cursor position and style.
    pub cursor: Cursor,
    /// How many lines the view is scrolled back (0 = at the bottom).
    pub display_offset: usize,
    /// Lines in the scrollback above the screen. Total height in lines is
    /// `history_size + lines`; the view shows lines
    /// `history_size - display_offset ..` of that (for a scrollbar).
    pub history_size: usize,
    /// The alternate screen (full-screen applications) is active.
    pub alt_screen: bool,
    /// The application wants mouse reports (clicks go to the application
    /// unless Shift is held).
    pub mouse_reporting: bool,
    /// A selection exists.
    pub has_selection: bool,
    /// `display_offset` only shows restored history above the program's output (see
    /// [`Terminal::history_pinned`](crate::Terminal::history_pinned)), the user did not scroll.
    pub history_pinned: bool,
    /// Combining-character clusters, referenced by [`Cell`].
    clusters: Vec<String>,
}

impl Snapshot {
    /// The cell at a visible position, if inside the grid.
    pub fn cell(&self, line: usize, col: usize) -> Option<&Cell> {
        if line < self.lines && col < self.cols {
            self.cells.get(line * self.cols + col)
        } else {
            None
        }
    }

    /// The cells of one visible line (empty slice if out of range).
    pub fn row(&self, line: usize) -> &[Cell] {
        if line >= self.lines {
            return &[];
        }
        let start = line * self.cols;
        self.cells.get(start..start + self.cols).unwrap_or(&[])
    }

    /// The full text of a cell including combining characters, or `None` if
    /// the cell has none (then `cell.ch` is the text).
    pub fn cluster(&self, cell: &Cell) -> Option<&str> {
        if cell.extra == 0 {
            return None;
        }
        self.clusters
            .get(cell.extra as usize - 1)
            .map(String::as_str)
    }

    /// Text of a cell as a string (allocates for single characters; for hot
    /// paths use `cell.ch` and [`Snapshot::cluster`]).
    pub fn text(&self, cell: &Cell) -> String {
        match self.cluster(cell) {
            Some(s) => s.to_owned(),
            None => cell.ch.to_string(),
        }
    }

    /// The text of one visible line, trailing blanks removed (mainly for
    /// tests and debugging).
    pub fn line_text(&self, line: usize) -> String {
        let mut s = String::new();
        for cell in self.row(line) {
            if cell.attrs.contains(CellAttrs::WIDE_SPACER) {
                continue;
            }
            match self.cluster(cell) {
                Some(c) => s.push_str(c),
                None if cell.ch == '\0' => s.push(' '),
                None => s.push(cell.ch),
            }
        }
        s.truncate(s.trim_end().len());
        s
    }

    /// Takes a snapshot of `term`. The caller holds the terminal lock.
    pub(crate) fn take<T: EventListener>(term: &Term<T>, palette: &Palette) -> Snapshot {
        let cols = term.columns();
        let lines = term.screen_lines();
        let content = term.renderable_content();
        let colors = content.colors;
        let background = palette.resolve(ansi::Color::Named(NamedColor::Background), colors);
        let foreground = palette.resolve(ansi::Color::Named(NamedColor::Foreground), colors);
        let cursor_color = palette.resolve(ansi::Color::Named(NamedColor::Cursor), colors);
        let offset = content.display_offset;
        let selection = content.selection;

        let mut cells = vec![Cell::blank(foreground); cols * lines];
        let mut clusters = Vec::new();
        for ind in content.display_iter {
            let Some(vp) = point_to_viewport(offset, ind.point) else {
                continue;
            };
            if vp.line >= lines || vp.column.0 >= cols {
                continue;
            }
            let cell = ind.cell;
            let flags = cell.flags;
            let mut fg = palette.resolve(cell.fg, colors);
            let mut bg = palette.resolve(cell.bg, colors);
            if flags.contains(Flags::DIM) {
                fg = fg.dimmed();
            }
            let mut default_bg = bg == background;
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                default_bg = false;
            }
            if flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            let selected = selection.is_some_and(|s| s.contains(ind.point));
            let bg = if selected {
                Some(palette.selection)
            } else if default_bg {
                None
            } else {
                Some(bg)
            };

            let mut attrs = CellAttrs::empty();
            attrs.set(CellAttrs::BOLD, flags.contains(Flags::BOLD));
            attrs.set(CellAttrs::ITALIC, flags.contains(Flags::ITALIC));
            attrs.set(CellAttrs::DIM, flags.contains(Flags::DIM));
            attrs.set(CellAttrs::STRIKEOUT, flags.contains(Flags::STRIKEOUT));
            attrs.set(CellAttrs::HIDDEN, flags.contains(Flags::HIDDEN));
            attrs.set(CellAttrs::INVERSE, flags.contains(Flags::INVERSE));
            attrs.set(CellAttrs::WIDE, flags.contains(Flags::WIDE_CHAR));
            attrs.set(
                CellAttrs::WIDE_SPACER,
                flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER),
            );
            attrs.set(CellAttrs::SELECTED, selected);

            let underline = if flags.contains(Flags::DOUBLE_UNDERLINE) {
                Underline::Double
            } else if flags.contains(Flags::UNDERCURL) {
                Underline::Curly
            } else if flags.contains(Flags::DOTTED_UNDERLINE) {
                Underline::Dotted
            } else if flags.contains(Flags::DASHED_UNDERLINE) {
                Underline::Dashed
            } else if flags.contains(Flags::UNDERLINE) {
                Underline::Single
            } else {
                Underline::None
            };
            let underline_color = cell
                .underline_color()
                .map_or(fg, |c| palette.resolve(c, colors));

            let mut extra = 0;
            if let Some(zw) = cell.zerowidth() {
                let mut s = String::new();
                s.push(cell.c);
                s.extend(zw.iter());
                clusters.push(s);
                extra = clusters.len() as u32;
            }
            cells[vp.line * cols + vp.column.0] = Cell {
                ch: cell.c,
                fg,
                bg,
                attrs,
                underline,
                underline_color,
                extra,
            };
        }

        let rc = content.cursor;
        let style = term.cursor_style();
        let shape = match rc.shape {
            ansi::CursorShape::Underline => CursorShape::Underline,
            ansi::CursorShape::Beam => CursorShape::Beam,
            ansi::CursorShape::HollowBlock => CursorShape::HollowBlock,
            ansi::CursorShape::Block | ansi::CursorShape::Hidden => CursorShape::Block,
        };
        let vp =
            point_to_viewport(offset, rc.point).filter(|p| p.line < lines && p.column.0 < cols);
        let cursor = Cursor {
            line: vp.map_or(0, |p| p.line),
            col: vp.map_or(0, |p| p.column.0),
            shape,
            blinking: style.blinking,
            visible: vp.is_some() && rc.shape != ansi::CursorShape::Hidden,
            wide: vp.is_some() && term.grid()[rc.point].flags.contains(Flags::WIDE_CHAR),
        };

        let mode = content.mode;
        Snapshot {
            cols,
            lines,
            cells,
            background,
            foreground,
            cursor_color,
            cursor,
            display_offset: offset,
            history_size: term.grid().history_size(),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            mouse_reporting: mode.intersects(TermMode::MOUSE_MODE),
            has_selection: selection.is_some(),
            history_pinned: false,
            clusters,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::GridSize;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Scroll;
    use alacritty_terminal::index::{Column, Line, Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn term_with(cols: usize, lines: usize, bytes: &[u8]) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &GridSize { cols, lines }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, bytes);
        t
    }

    fn snap(t: &Term<VoidListener>) -> Snapshot {
        Snapshot::take(t, &Palette::default())
    }

    #[test]
    fn colours_attributes_and_wide_chars() {
        let t = term_with(10, 3, "\x1b[31mR\x1b[0m\x1b[7mI\x1b[0m界x".as_bytes());
        let s = snap(&t);
        let p = Palette::default();
        assert_eq!((s.cols, s.lines), (10, 3));
        assert_eq!(s.cells.len(), 30);
        let r = s.cell(0, 0).unwrap();
        assert_eq!(r.ch, 'R');
        assert_eq!(r.fg, p.ansi[1]);
        assert_eq!(r.bg, None);
        // Inverse: background is the default foreground, text the background.
        let i = s.cell(0, 1).unwrap();
        assert_eq!(i.bg, Some(p.foreground));
        assert_eq!(i.fg, p.background);
        assert!(i.attrs.contains(CellAttrs::INVERSE));
        assert!(s.cell(0, 2).unwrap().attrs.contains(CellAttrs::WIDE));
        assert!(s.cell(0, 3).unwrap().attrs.contains(CellAttrs::WIDE_SPACER));
        assert_eq!(s.cell(0, 4).unwrap().ch, 'x');
        assert_eq!(s.line_text(0), "RI界x");
        assert!(s.cursor.visible);
        assert_eq!((s.cursor.line, s.cursor.col), (0, 5));
        assert_eq!(s.background, p.background);
        assert!(s.cell(5, 0).is_none());
        assert!(s.cell(0, 10).is_none());
    }

    #[test]
    fn truecolor_256_and_attributes() {
        let t = term_with(
            20,
            2,
            b"\x1b[38;2;1;2;3mA\x1b[48;5;196mB\x1b[0m\x1b[1;3;9mC\x1b[0m\x1b[2;31mD\x1b[0m\x1b[8mE\x1b[0m",
        );
        let s = snap(&t);
        let p = Palette::default();
        assert_eq!(s.cell(0, 0).unwrap().fg, Rgb::new(1, 2, 3));
        assert_eq!(s.cell(0, 1).unwrap().bg, Some(Rgb::new(255, 0, 0)));
        let c = s.cell(0, 2).unwrap();
        assert!(
            c.attrs
                .contains(CellAttrs::BOLD | CellAttrs::ITALIC | CellAttrs::STRIKEOUT)
        );
        let d = s.cell(0, 3).unwrap();
        assert!(d.attrs.contains(CellAttrs::DIM));
        assert_eq!(d.fg, p.ansi[1].dimmed());
        let e = s.cell(0, 4).unwrap();
        assert!(e.attrs.contains(CellAttrs::HIDDEN));
        assert_eq!(e.fg, p.background);
    }

    #[test]
    fn underline_variants() {
        let t = term_with(
            10,
            1,
            b"\x1b[4ma\x1b[4:2mb\x1b[4:3mc\x1b[4:4md\x1b[4:5me\x1b[0m\x1b[4;58;2;9;9;9mf",
        );
        let s = snap(&t);
        let u: Vec<_> = (0..6).map(|c| s.cell(0, c).unwrap().underline).collect();
        assert_eq!(
            u,
            [
                Underline::Single,
                Underline::Double,
                Underline::Curly,
                Underline::Dotted,
                Underline::Dashed,
                Underline::Single
            ]
        );
        assert_eq!(s.cell(0, 0).unwrap().underline_color, s.foreground);
        assert_eq!(s.cell(0, 5).unwrap().underline_color, Rgb::new(9, 9, 9));
    }

    #[test]
    fn combining_characters_form_clusters() {
        let t = term_with(10, 1, "e\u{301}x".as_bytes());
        let s = snap(&t);
        let e = s.cell(0, 0).unwrap();
        assert!(e.has_cluster());
        assert_eq!(s.cluster(e), Some("e\u{301}"));
        assert_eq!(s.text(e), "e\u{301}");
        assert_eq!(s.cell(0, 1).unwrap().ch, 'x');
        assert_eq!(s.cluster(s.cell(0, 1).unwrap()), None);
    }

    #[test]
    fn cursor_hidden_and_shapes() {
        let s = snap(&term_with(10, 2, b"\x1b[?25l"));
        assert!(!s.cursor.visible);
        let s = snap(&term_with(10, 2, b"\x1b[6 q"));
        assert_eq!(s.cursor.shape, CursorShape::Beam);
        assert!(!s.cursor.blinking);
        let s = snap(&term_with(10, 2, b"\x1b[3 q"));
        assert_eq!(s.cursor.shape, CursorShape::Underline);
        assert!(s.cursor.blinking);
        let s = snap(&term_with(10, 2, "ab界".as_bytes()));
        assert_eq!(s.cursor.col, 4);
        let s = snap(&term_with(10, 2, "ab界\x1b[D\x1b[D".as_bytes()));
        assert_eq!(s.cursor.col, 2);
        assert!(s.cursor.wide);
    }

    #[test]
    fn scrolled_view_and_history() {
        let mut out = String::new();
        for i in 0..10 {
            out.push_str(&format!("line{i}\r\n"));
        }
        let mut t = term_with(10, 3, out.as_bytes());
        let s = snap(&t);
        assert_eq!(s.history_size, 8);
        assert_eq!(s.display_offset, 0);
        assert_eq!(s.line_text(0), "line8");
        assert_eq!(s.line_text(1), "line9");
        assert!(s.cursor.visible);
        t.scroll_display(Scroll::Delta(5));
        let s = snap(&t);
        assert_eq!(s.display_offset, 5);
        assert_eq!(s.line_text(0), "line3");
        // Cursor (bottom line) is out of view.
        assert!(!s.cursor.visible);
    }

    #[test]
    fn selection_marks_cells() {
        let mut t = term_with(10, 2, b"hello world");
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(1)),
            Side::Left,
        );
        sel.update(Point::new(Line(0), Column(3)), Side::Right);
        t.selection = Some(sel);
        let s = snap(&t);
        let p = Palette::default();
        assert!(s.has_selection);
        assert!(!s.cell(0, 0).unwrap().attrs.contains(CellAttrs::SELECTED));
        for c in 1..=3 {
            let cell = s.cell(0, c).unwrap();
            assert!(cell.attrs.contains(CellAttrs::SELECTED));
            assert_eq!(cell.bg, Some(p.selection));
        }
        assert!(!s.cell(0, 4).unwrap().attrs.contains(CellAttrs::SELECTED));
    }

    #[test]
    fn modes_and_app_colours() {
        let s = snap(&term_with(10, 2, b"\x1b[?1049h\x1b[?1000h"));
        assert!(s.alt_screen);
        assert!(s.mouse_reporting);
        // OSC 11 sets the background, OSC 4 a palette entry.
        let s = snap(&term_with(
            10,
            2,
            b"\x1b]11;rgb:10/20/30\x07\x1b]4;1;rgb:ff/00/ff\x07\x1b[31mx",
        ));
        assert_eq!(s.background, Rgb::new(0x10, 0x20, 0x30));
        assert_eq!(s.cell(0, 0).unwrap().fg, Rgb::new(255, 0, 255));
    }

    #[test]
    fn row_and_bounds() {
        let s = snap(&term_with(4, 2, b"abcd"));
        assert_eq!(s.row(0).len(), 4);
        assert!(s.row(2).is_empty());
        assert!(s.cell(1, 0).unwrap().is_blank());
        assert!(!s.cell(0, 0).unwrap().is_blank());
    }
}
