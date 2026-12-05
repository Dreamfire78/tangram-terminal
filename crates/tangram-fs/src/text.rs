//! Text decoding/encoding for the editor: encoding and line-ending detection, round-trip safe.
//!
//! Decoded text always uses `\n`; the original style lives in `TextFormat` and is applied again by `encode`.
//! Files with mixed line endings are normalized to the more frequent style when saved.

use crate::types::{Encoding, LineEnding, TextFormat};

const BINARY_SNIFF: usize = 8192;

/// Result of `decode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    Text { text: String, format: TextFormat },
    Binary,
}

/// Fewest bytes of a BOM-less file that are enough to call it UTF-16 (shorter files stay UTF-8/binary).
const UTF16_SNIFF_MIN: usize = 8;

/// Heuristic for UTF-16 without a BOM, from the first bytes of a file (call it only when no BOM is present).
///
/// Careful by design: "binary" is better than wrongly decoded text. Accepted only if, in the sample, the NUL bytes
/// sit almost exclusively on one side of the 16-bit units (at least 40 % of the units have one, at most 2 % have
/// one on the other side: mostly-ASCII text) and the sample decodes as UTF-16 without control characters (other than
/// tab, line feed, form feed, carriage return, escape), C1 controls, NUL or U+FFFE/U+FFFF. A sample cut inside a
/// surrogate pair at its end is tolerated. Text without Latin characters (e.g. Cyrillic, CJK only) has no NULs and
/// is not recognized (it stays "binary"). Returns the `...NoBom` encoding or `None`.
pub fn sniff_utf16(sample: &[u8]) -> Option<Encoding> {
    let n = sample.len().min(BINARY_SNIFF) & !1;
    if n < UTF16_SNIFF_MIN {
        return None;
    }
    let sample = &sample[..n];
    let pairs = n / 2;
    let (mut zero_lo, mut zero_hi) = (0usize, 0usize);
    for c in sample.as_chunks::<2>().0 {
        zero_lo += usize::from(c[0] == 0);
        zero_hi += usize::from(c[1] == 0);
    }
    // LE ASCII: high byte (second) is zero; BE ASCII: first byte is zero.
    let (le, dominant, other) = if zero_hi >= zero_lo {
        (true, zero_hi, zero_lo)
    } else {
        (false, zero_lo, zero_hi)
    };
    if dominant * 10 < pairs * 4 || other * 50 > pairs {
        return None;
    }
    let mut units: Vec<u16> = sample
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| {
            if le {
                u16::from_le_bytes(c)
            } else {
                u16::from_be_bytes(c)
            }
        })
        .collect();
    // An unpaired high surrogate at the very end may just be the cut of the sample.
    if units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
        units.pop();
    }
    for r in char::decode_utf16(units.iter().copied()) {
        let Ok(ch) = r else { return None };
        let c = ch as u32;
        let ctrl = c < 0x20 && !matches!(c, 0x09 | 0x0A | 0x0C | 0x0D | 0x1B);
        if ctrl || (0x7F..0xA0).contains(&c) || c == 0xFFFE || c == 0xFFFF {
            return None;
        }
    }
    Some(if le {
        Encoding::Utf16LeNoBom
    } else {
        Encoding::Utf16BeNoBom
    })
}

/// Detect encoding and decode. `Binary` for NUL bytes (without UTF-16 BOM or UTF-16 heuristic), invalid UTF-8 or
/// invalid UTF-16.
pub fn decode(bytes: &[u8]) -> Decoded {
    let (encoding, body) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (Encoding::Utf8Bom, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (Encoding::Utf16Le, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (Encoding::Utf16Be, rest)
    } else if let Some(enc) = sniff_utf16(bytes) {
        (enc, bytes)
    } else {
        (Encoding::Utf8, bytes)
    };

    let raw: String = match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => {
            if body.iter().take(BINARY_SNIFF).any(|&b| b == 0) {
                return Decoded::Binary;
            }
            match std::str::from_utf8(body) {
                Ok(s) => s.to_owned(),
                Err(_) => return Decoded::Binary,
            }
        }
        Encoding::Utf16Le | Encoding::Utf16Be | Encoding::Utf16LeNoBom | Encoding::Utf16BeNoBom => {
            let little = matches!(encoding, Encoding::Utf16Le | Encoding::Utf16LeNoBom);
            if body.len() % 2 != 0 {
                return Decoded::Binary;
            }
            let units: Vec<u16> = body
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| {
                    if little {
                        u16::from_le_bytes(c)
                    } else {
                        u16::from_be_bytes(c)
                    }
                })
                .collect();
            match String::from_utf16(&units) {
                Ok(s) => s,
                Err(_) => return Decoded::Binary,
            }
        }
    };

    let crlf = raw.matches("\r\n").count();
    let lf_total = raw.matches('\n').count();
    let lf_only = lf_total - crlf;
    let line_ending = match (crlf, lf_only) {
        (0, _) => LineEnding::Lf,
        (_, 0) => LineEnding::Crlf,
        _ => LineEnding::Mixed,
    };
    let text = if crlf > 0 {
        raw.replace("\r\n", "\n")
    } else {
        raw
    };
    Decoded::Text {
        text,
        format: TextFormat {
            encoding,
            line_ending,
            save_crlf: crlf > lf_only,
        },
    }
}

/// Encode text (with `\n` line breaks) back into bytes using `format`.
pub fn encode(text: &str, format: TextFormat) -> Vec<u8> {
    // Stray CRLF in the editor text must not become CR CR LF.
    let normalized: std::borrow::Cow<'_, str> = if text.contains("\r\n") {
        text.replace("\r\n", "\n").into()
    } else {
        text.into()
    };
    let body: std::borrow::Cow<'_, str> = if format.save_crlf && normalized.contains('\n') {
        normalized.replace('\n', "\r\n").into()
    } else {
        normalized
    };
    match format.encoding {
        Encoding::Utf8 => body.as_bytes().to_vec(),
        Encoding::Utf8Bom => {
            let mut v = vec![0xEF, 0xBB, 0xBF];
            v.extend_from_slice(body.as_bytes());
            v
        }
        Encoding::Utf16Le => {
            let mut v = vec![0xFF, 0xFE];
            for u in body.encode_utf16() {
                v.extend_from_slice(&u.to_le_bytes());
            }
            v
        }
        Encoding::Utf16Be => {
            let mut v = vec![0xFE, 0xFF];
            for u in body.encode_utf16() {
                v.extend_from_slice(&u.to_be_bytes());
            }
            v
        }
        Encoding::Utf16LeNoBom => body.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        Encoding::Utf16BeNoBom => body.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(d: Decoded) -> (String, TextFormat) {
        match d {
            Decoded::Text { text, format } => (text, format),
            Decoded::Binary => panic!("expected text"),
        }
    }

    #[test]
    fn utf8_lf() {
        let (t, f) = text_of(decode("a\nb\n".as_bytes()));
        assert_eq!(t, "a\nb\n");
        assert_eq!(f.encoding, Encoding::Utf8);
        assert_eq!(f.line_ending, LineEnding::Lf);
    }

    #[test]
    fn crlf_roundtrip() {
        let src = "a\r\nb\r\n";
        let (t, f) = text_of(decode(src.as_bytes()));
        assert_eq!(t, "a\nb\n");
        assert_eq!(f.line_ending, LineEnding::Crlf);
        assert_eq!(encode(&t, f), src.as_bytes());
    }

    #[test]
    fn mixed_normalizes_to_majority() {
        let (t, f) = text_of(decode(b"a\r\nb\r\nc\n"));
        assert_eq!(f.line_ending, LineEnding::Mixed);
        assert!(f.save_crlf);
        assert_eq!(encode(&t, f), b"a\r\nb\r\nc\r\n");
    }

    #[test]
    fn bom_and_utf16_roundtrip() {
        for src in [
            encode(
                "äö€𝄞\n",
                TextFormat {
                    encoding: Encoding::Utf8Bom,
                    ..Default::default()
                },
            ),
            encode(
                "äö€𝄞\r\nx",
                TextFormat {
                    encoding: Encoding::Utf16Le,
                    save_crlf: true,
                    line_ending: LineEnding::Crlf,
                },
            ),
            encode(
                "äö€𝄞\nx",
                TextFormat {
                    encoding: Encoding::Utf16Be,
                    ..Default::default()
                },
            ),
        ] {
            let (t, f) = text_of(decode(&src));
            assert_eq!(encode(&t, f), src);
            assert!(t.contains("äö€𝄞"));
        }
    }

    #[test]
    fn binary_detection() {
        assert_eq!(decode(b"ab\0cd"), Decoded::Binary);
        assert_eq!(decode(&[0xFF, 0x00, 0xC3, 0x28]), Decoded::Binary);
        assert_eq!(decode(&[0xC3, 0x28]), Decoded::Binary); // invalid UTF-8
        assert_eq!(decode(&[0xFF, 0xFE, 0x41]), Decoded::Binary); // odd UTF-16 length
    }

    #[test]
    fn empty_is_text() {
        let (t, f) = text_of(decode(b""));
        assert_eq!(t, "");
        assert_eq!(f, TextFormat::default());
    }

    fn utf16(s: &str, le: bool) -> Vec<u8> {
        s.encode_utf16()
            .flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() })
            .collect()
    }

    #[test]
    fn utf16_without_bom_is_detected_and_roundtrips() {
        for (le, enc) in [
            (true, Encoding::Utf16LeNoBom),
            (false, Encoding::Utf16BeNoBom),
        ] {
            let src = utf16("Zeile eins\r\nZeile zwei äö€ 𝄞\r\n", le);
            let (t, f) = text_of(decode(&src));
            assert_eq!(f.encoding, enc);
            assert_eq!(t, "Zeile eins\nZeile zwei äö€ 𝄞\n");
            assert_eq!(f.line_ending, LineEnding::Crlf);
            assert_eq!(encode(&t, f), src, "saving keeps the encoding, adds no BOM");
        }
    }

    #[test]
    fn utf16_without_bom_sniff_cases() {
        // Mostly ASCII with a few non-Latin characters: still recognized.
        let mixed = utf16("abc def ghi jkl mno pqr stu vwx yz Привет\n", true);
        assert_eq!(sniff_utf16(&mixed), Some(Encoding::Utf16LeNoBom));
        // Sample cut inside a surrogate pair at its end.
        let mut cut = utf16(&"a".repeat(10), false);
        cut.extend_from_slice(&[0xD8, 0x34]);
        assert_eq!(sniff_utf16(&cut), Some(Encoding::Utf16BeNoBom));
        // Too short, plain ASCII/UTF-8, empty.
        assert_eq!(sniff_utf16(&utf16("ab", true)), None);
        assert_eq!(sniff_utf16(b"just some ascii text\n"), None);
        assert_eq!(sniff_utf16(b""), None);
        // Pure Cyrillic has no NULs: stays binary (documented limitation).
        assert!(matches!(
            decode(&utf16("Привет мир, как дела", true)),
            Decoded::Binary
        ));
    }

    #[test]
    fn binary_files_are_not_mistaken_for_utf16() {
        // PE header-like data: NULs on both sides.
        let mut exe = b"MZ\x90\0\x03\0\0\0\x04\0\0\0\xFF\xFF\0\0".repeat(50);
        exe.extend_from_slice(&[0u8; 400]);
        assert!(matches!(decode(&exe), Decoded::Binary));
        // PNG: signature plus IHDR chunk, then compressed-looking bytes.
        let mut png = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D,
        ];
        png.extend_from_slice(b"IHDR\0\0\x01\0\0\0\x01\0\x08\x06\0\0\0");
        png.extend((0..2000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8));
        assert!(matches!(decode(&png), Decoded::Binary));
        // All zeros, and 16-bit samples with small values (control characters).
        assert!(matches!(decode(&[0u8; 64]), Decoded::Binary));
        let samples: Vec<u8> = (0..200u16).flat_map(|i| (i % 7).to_le_bytes()).collect();
        assert!(matches!(decode(&samples), Decoded::Binary));
        // Looks like UTF-16 but contains a lone low surrogate: not text.
        let mut bad = utf16("hello world, hello", true);
        bad.extend_from_slice(&[0x00, 0xDC]);
        bad.extend(utf16(" more", true));
        assert!(matches!(decode(&bad), Decoded::Binary));
    }
}
