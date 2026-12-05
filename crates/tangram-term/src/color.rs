//! Colours: the [`Rgb`] type, the user colour scheme ([`Palette`]) and the
//! xterm 256-colour table.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{self, NamedColor};

/// A 24-bit colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl Rgb {
    /// A colour from its components.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// A colour from `0xRRGGBB`.
    pub const fn from_hex(v: u32) -> Self {
        Self {
            r: (v >> 16) as u8,
            g: (v >> 8) as u8,
            b: v as u8,
        }
    }

    /// The colour at two thirds of its brightness (used for "dim"/faint text).
    pub const fn dimmed(self) -> Self {
        Self {
            r: (self.r as u16 * 2 / 3) as u8,
            g: (self.g as u16 * 2 / 3) as u8,
            b: (self.b as u16 * 2 / 3) as u8,
        }
    }
}

impl From<ansi::Rgb> for Rgb {
    fn from(c: ansi::Rgb) -> Self {
        Self::new(c.r, c.g, c.b)
    }
}

impl From<Rgb> for ansi::Rgb {
    fn from(c: Rgb) -> Self {
        ansi::Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }
    }
}

/// A terminal colour scheme. Can be changed at runtime
/// ([`Terminal::set_options`](crate::Terminal::set_options)).
///
/// Colours an application sets itself (OSC 4/10/11/12) take precedence until
/// it resets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Default text colour.
    pub foreground: Rgb,
    /// Default background colour.
    pub background: Rgb,
    /// Cursor colour.
    pub cursor: Rgb,
    /// Background of selected cells.
    pub selection: Rgb,
    /// The 16 ANSI colours: black, red, green, yellow, blue, magenta, cyan,
    /// white, then the bright variants in the same order.
    pub ansi: [Rgb; 16],
}

impl Default for Palette {
    /// Windows Terminal "Campbell".
    fn default() -> Self {
        Self {
            foreground: Rgb::from_hex(0xCCCCCC),
            background: Rgb::from_hex(0x0C0C0C),
            cursor: Rgb::from_hex(0xFFFFFF),
            selection: Rgb::from_hex(0x264F78),
            ansi: [
                Rgb::from_hex(0x0C0C0C),
                Rgb::from_hex(0xC50F1F),
                Rgb::from_hex(0x13A10E),
                Rgb::from_hex(0xC19C00),
                Rgb::from_hex(0x0037DA),
                Rgb::from_hex(0x881798),
                Rgb::from_hex(0x3A96DD),
                Rgb::from_hex(0xCCCCCC),
                Rgb::from_hex(0x767676),
                Rgb::from_hex(0xE74856),
                Rgb::from_hex(0x16C60C),
                Rgb::from_hex(0xF9F1A5),
                Rgb::from_hex(0x3B78FF),
                Rgb::from_hex(0xB4009E),
                Rgb::from_hex(0x61D6D6),
                Rgb::from_hex(0xF2F2F2),
            ],
        }
    }
}

impl Palette {
    /// Colour for an alacritty colour index without application overrides:
    /// `0..=15` ANSI, `16..=231` colour cube, `232..=255` grey ramp,
    /// `256..` named extras (foreground, background, cursor, dim colours, ...).
    pub(crate) fn indexed(&self, index: usize) -> Rgb {
        match index {
            0..=15 => self.ansi[index],
            16..=231 => {
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let i = index - 16;
                Rgb::new(LEVELS[i / 36], LEVELS[(i / 6) % 6], LEVELS[i % 6])
            }
            232..=255 => {
                let v = 8 + 10 * (index - 232) as u8;
                Rgb::new(v, v, v)
            }
            i if i == NamedColor::Foreground as usize => self.foreground,
            i if i == NamedColor::Background as usize => self.background,
            i if i == NamedColor::Cursor as usize => self.cursor,
            i if i == NamedColor::BrightForeground as usize => self.ansi[15],
            i if i == NamedColor::DimForeground as usize => self.foreground.dimmed(),
            i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
                self.ansi[i - NamedColor::DimBlack as usize].dimmed()
            }
            _ => self.foreground,
        }
    }

    /// Colour for an alacritty index, honouring application overrides.
    pub(crate) fn resolve_index(&self, index: usize, overrides: &Colors) -> Rgb {
        match overrides[index] {
            Some(c) => c.into(),
            None => self.indexed(index),
        }
    }

    /// Resolves a cell colour, honouring application overrides (OSC 4/10/11).
    pub(crate) fn resolve(&self, color: ansi::Color, overrides: &Colors) -> Rgb {
        match color {
            ansi::Color::Spec(c) => c.into(),
            ansi::Color::Named(n) => self.resolve_index(n as usize, overrides),
            ansi::Color::Indexed(i) => self.resolve_index(i as usize, overrides),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xterm_cube_and_grey_ramp() {
        let p = Palette::default();
        assert_eq!(p.indexed(16), Rgb::new(0, 0, 0));
        assert_eq!(p.indexed(231), Rgb::new(255, 255, 255));
        assert_eq!(p.indexed(196), Rgb::new(255, 0, 0));
        assert_eq!(p.indexed(232), Rgb::new(8, 8, 8));
        assert_eq!(p.indexed(255), Rgb::new(238, 238, 238));
    }

    #[test]
    fn named_extras_follow_palette() {
        let mut p = Palette {
            foreground: Rgb::from_hex(0x112233),
            ..Palette::default()
        };
        p.ansi[1] = Rgb::from_hex(0x990000);
        assert_eq!(p.indexed(NamedColor::Foreground as usize), p.foreground);
        assert_eq!(p.indexed(NamedColor::Background as usize), p.background);
        assert_eq!(p.indexed(NamedColor::Cursor as usize), p.cursor);
        assert_eq!(p.indexed(1), Rgb::from_hex(0x990000));
        assert_eq!(
            p.indexed(NamedColor::DimRed as usize),
            Rgb::from_hex(0x990000).dimmed()
        );
    }

    #[test]
    fn overrides_win() {
        let p = Palette::default();
        let mut o = Colors::default();
        o[1] = Some(ansi::Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(p.resolve(ansi::Color::Indexed(1), &o), Rgb::new(1, 2, 3));
        assert_eq!(
            p.resolve(ansi::Color::Named(NamedColor::Green), &o),
            p.ansi[2]
        );
        assert_eq!(
            p.resolve(ansi::Color::Spec(ansi::Rgb { r: 9, g: 8, b: 7 }), &o),
            Rgb::new(9, 8, 7)
        );
    }

    #[test]
    fn hex_and_dim() {
        assert_eq!(Rgb::from_hex(0x123456), Rgb::new(0x12, 0x34, 0x56));
        assert_eq!(Rgb::new(90, 30, 255).dimmed(), Rgb::new(60, 20, 170));
    }
}
