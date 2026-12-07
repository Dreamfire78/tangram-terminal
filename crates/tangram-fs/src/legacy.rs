//! Single-byte encodings (Windows-1252, ISO-8859-1, ISO-8859-15): own tables, no dependency.
//!
//! Every byte maps to exactly one character and back, so decoding and encoding round-trip byte for byte. The five
//! bytes Windows-1252 leaves undefined (0x81, 0x8D, 0x8F, 0x90, 0x9D) map to the C1 control of the same number, as
//! in the WHATWG encoding standard.

use crate::types::Encoding;

/// Windows-1252, bytes 0x80..=0x9F (the rest equals ISO-8859-1).
const CP1252_80: [u16; 32] = [
    0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, // 0x80
    0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x008D, 0x017D, 0x008F, // 0x88
    0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, // 0x90
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178, // 0x98
];

/// ISO-8859-15: the eight positions that differ from ISO-8859-1 (byte, character).
const LATIN9: [(u8, u16); 8] = [
    (0xA4, 0x20AC),
    (0xA6, 0x0160),
    (0xA8, 0x0161),
    (0xB4, 0x017D),
    (0xB8, 0x017E),
    (0xBC, 0x0152),
    (0xBD, 0x0153),
    (0xBE, 0x0178),
];

fn ch(c: u16) -> char {
    // All table entries are valid scalar values (no surrogates).
    char::from_u32(u32::from(c)).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// The character of byte `b` in the single-byte encoding `enc` (UTF encodings: ISO-8859-1).
pub(crate) fn decode_byte(enc: Encoding, b: u8) -> char {
    match enc {
        Encoding::Windows1252 if (0x80..0xA0).contains(&b) => ch(CP1252_80[usize::from(b - 0x80)]),
        Encoding::Iso8859_15 => match LATIN9.iter().find(|(x, _)| *x == b) {
            Some((_, c)) => ch(*c),
            None => char::from(b),
        },
        _ => char::from(b),
    }
}

/// The byte of `c` in the single-byte encoding `enc`, `None` if it has none.
pub(crate) fn encode_char(enc: Encoding, c: char) -> Option<u8> {
    let u = u32::from(c);
    match enc {
        Encoding::Windows1252 => {
            if u < 0x80 || (0xA0..0x100).contains(&u) {
                return u8::try_from(u).ok();
            }
            let pos = CP1252_80.iter().position(|&x| u32::from(x) == u)?;
            u8::try_from(0x80 + pos).ok()
        }
        Encoding::Iso8859_15 => {
            if let Some((b, _)) = LATIN9.iter().find(|(_, x)| u32::from(*x) == u) {
                return Some(*b);
            }
            // The replaced characters of ISO-8859-1 (e.g. U+00A4) have no byte here.
            let b = u8::try_from(u).ok()?;
            if LATIN9.iter().any(|(x, _)| *x == b) {
                None
            } else {
                Some(b)
            }
        }
        _ => u8::try_from(u).ok(),
    }
}

/// Decode `bytes` (never fails: every byte is a character).
pub(crate) fn decode(enc: Encoding, bytes: &[u8]) -> String {
    let ascii = bytes.iter().take_while(|b| b.is_ascii()).count();
    let mut s = String::with_capacity(bytes.len() + bytes.len() / 8);
    // The ASCII prefix is valid UTF-8 as it is.
    s.push_str(std::str::from_utf8(&bytes[..ascii]).unwrap_or_default());
    s.extend(bytes[ascii..].iter().map(|&b| decode_byte(enc, b)));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Encoding; 3] = [
        Encoding::Windows1252,
        Encoding::Iso8859_1,
        Encoding::Iso8859_15,
    ];

    #[test]
    fn every_byte_round_trips() {
        for enc in ALL {
            let mut seen = std::collections::HashSet::new();
            for b in 0..=255u8 {
                let c = decode_byte(enc, b);
                assert!(seen.insert(c), "{enc:?}: {b:#x} maps to a character twice");
                assert_eq!(encode_char(enc, c), Some(b), "{enc:?}: {b:#x} -> {c:?}");
            }
            let all: Vec<u8> = (0..=255u8).collect();
            let s = decode(enc, &all);
            assert_eq!(s.chars().count(), 256);
            let back: Vec<u8> = s.chars().map(|c| encode_char(enc, c).unwrap()).collect();
            assert_eq!(back, all);
        }
    }

    #[test]
    fn known_characters() {
        let w = Encoding::Windows1252;
        assert_eq!(decode_byte(w, 0x80), '\u{20AC}');
        assert_eq!(decode_byte(w, 0x84), '\u{201E}');
        assert_eq!(decode_byte(w, 0x9F), '\u{0178}');
        assert_eq!(decode_byte(w, 0xFC), '\u{00FC}');
        for hole in [0x81u8, 0x8D, 0x8F, 0x90, 0x9D] {
            assert_eq!(decode_byte(w, hole), char::from(hole));
        }
        // C1 controls without a hole have no byte in Windows-1252.
        assert_eq!(encode_char(w, '\u{0080}'), None);
        assert_eq!(encode_char(w, '\u{2192}'), None);
        let l1 = Encoding::Iso8859_1;
        assert_eq!(decode_byte(l1, 0x80), '\u{0080}');
        assert_eq!(encode_char(l1, '\u{20AC}'), None);
        let l9 = Encoding::Iso8859_15;
        assert_eq!(decode_byte(l9, 0xA4), '\u{20AC}');
        assert_eq!(encode_char(l9, '\u{20AC}'), Some(0xA4));
        assert_eq!(encode_char(l9, '\u{00A4}'), None);
        assert_eq!(decode_byte(l9, 0xE4), '\u{00E4}');
    }
}
