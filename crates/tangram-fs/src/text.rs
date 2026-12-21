//! Text decoding/encoding for the editor: encoding and line-ending detection, round-trip safe.
//!
//! Decoded text always uses `\n`; the original style lives in `TextFormat` and is applied again by `encode`.
//! Files with mixed line endings are normalized to the more frequent style when saved.

use crate::types::{Encoding, LineEnding, TextFormat};

const BINARY_SNIFF: usize = 8192;

/// Result of `decode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    /// Valid text.
    Text {
        /// The decoded text, line endings normalized to `\n`.
        text: String,
        /// Encoding and line ending to write it back with.
        format: TextFormat,
    },
    /// The file is not text.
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

/// Most suspicious bytes (control characters other than BS/TAB/LF/VT/FF/CR/SUB/ESC, DEL, the five undefined bytes
/// of Windows-1252) text guessed as Windows-1252 may contain: one per started KiB. Random or compressed data has
/// about 13 % of them, real text almost never one (a stray control character, a DOS end-of-file mark is allowed).
const SUSPICIOUS_PER: usize = 1024;

/// Whether bytes that are neither UTF-8 nor UTF-16 look like text in a single-byte encoding (checks all of them):
/// no NUL byte and at most one suspicious byte per started KiB (see [`SUSPICIOUS_PER`]).
pub fn looks_like_single_byte_text(bytes: &[u8]) -> bool {
    let mut suspicious = 0usize;
    for &b in bytes {
        match b {
            0 => return false,
            0x08..=0x0D | 0x1A | 0x1B => {}
            0x01..=0x1F | 0x7F | 0x81 | 0x8D | 0x8F | 0x90 | 0x9D => suspicious += 1,
            _ => {}
        }
    }
    suspicious <= bytes.len().div_ceil(SUSPICIOUS_PER)
}

/// Detect encoding and decode. A BOM decides UTF-8/UTF-16; without one, UTF-16 by heuristic ([`sniff_utf16`]), then
/// UTF-8, then Windows-1252 if the bytes look like text ([`looks_like_single_byte_text`]). `Binary` for NUL bytes
/// (without UTF-16 BOM or UTF-16 heuristic), invalid UTF-8 or UTF-16 after a BOM, invalid UTF-16 and anything that
/// does not look like text.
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

    match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => {
            if body.iter().take(BINARY_SNIFF).any(|&b| b == 0) {
                return Decoded::Binary;
            }
            match std::str::from_utf8(body) {
                Ok(s) => finish(s.to_owned(), encoding),
                // Only without a BOM: a UTF-8 BOM followed by something else is not a text file we understand.
                Err(_) if encoding == Encoding::Utf8 && looks_like_single_byte_text(body) => {
                    finish(
                        crate::legacy::decode(Encoding::Windows1252, body),
                        Encoding::Windows1252,
                    )
                }
                Err(_) => Decoded::Binary,
            }
        }
        _ => match decode_utf16(body, encoding) {
            Some(s) => finish(s, encoding),
            None => Decoded::Binary,
        },
    }
}

/// UTF-16 in the byte order of `encoding` (the BOM already removed); `None` if not valid.
fn decode_utf16(body: &[u8], encoding: Encoding) -> Option<String> {
    let little = matches!(encoding, Encoding::Utf16Le | Encoding::Utf16LeNoBom);
    if !body.len().is_multiple_of(2) {
        return None;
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
    String::from_utf16(&units).ok()
}

/// Decode in a given encoding ("Reopen with encoding"): no guessing, no binary check. UTF-8 and UTF-16 keep a BOM
/// that is there (the result says `Utf8Bom`/`Utf16Le`/`Utf16Be`) and are read without one otherwise; the
/// single-byte encodings always work. `None` if the bytes are not valid UTF-8/UTF-16 (nothing is replaced: the text
/// must save back to the same bytes).
pub fn decode_as(bytes: &[u8], encoding: Encoding) -> Option<Decoded> {
    let (encoding, raw) = chars_as(bytes, encoding)?;
    Some(finish(raw, encoding))
}

/// NUL as shown in a file opened with [`decode_raw`] (SYMBOL FOR NULL).
pub const RAW_NUL: char = '\u{2400}';
/// CR as shown in a file opened with [`decode_raw`] (SYMBOL FOR CARRIAGE RETURN).
pub const RAW_CR: char = '\u{240D}';

/// Decode a file that is not text anyway ("Open anyway"): like [`decode_as`], but NUL becomes [`RAW_NUL`] and
/// CR [`RAW_CR`], and line endings stay as they are (only LF breaks lines). [`encode`] with `format.raw` writes
/// them back, so unchanged bytes stay the same, also with mixed line endings. `None` if the bytes are not valid
/// UTF-8/UTF-16, or if the decoded text already contains one of the two symbols (it would not come back as itself).
pub fn decode_raw(bytes: &[u8], encoding: Encoding) -> Option<Decoded> {
    let (encoding, text) = chars_as(bytes, encoding)?;
    if text.contains([RAW_NUL, RAW_CR]) {
        return None;
    }
    let text: String = text
        .chars()
        .map(|c| match c {
            '\0' => RAW_NUL,
            '\r' => RAW_CR,
            c => c,
        })
        .collect();
    Some(Decoded::Text {
        text,
        format: TextFormat {
            encoding,
            raw: true,
            ..TextFormat::default()
        },
    })
}

/// The characters of `bytes` in `encoding` (with the BOM rule of [`decode_as`]), line endings untouched.
fn chars_as(bytes: &[u8], encoding: Encoding) -> Option<(Encoding, String)> {
    Some(match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
            Some(rest) => (
                Encoding::Utf8Bom,
                std::str::from_utf8(rest).ok()?.to_owned(),
            ),
            None => (Encoding::Utf8, std::str::from_utf8(bytes).ok()?.to_owned()),
        },
        Encoding::Utf16Le | Encoding::Utf16LeNoBom => match bytes.strip_prefix(&[0xFF, 0xFE]) {
            Some(rest) => (Encoding::Utf16Le, decode_utf16(rest, Encoding::Utf16Le)?),
            None => (
                Encoding::Utf16LeNoBom,
                decode_utf16(bytes, Encoding::Utf16LeNoBom)?,
            ),
        },
        Encoding::Utf16Be | Encoding::Utf16BeNoBom => match bytes.strip_prefix(&[0xFE, 0xFF]) {
            Some(rest) => (Encoding::Utf16Be, decode_utf16(rest, Encoding::Utf16Be)?),
            None => (
                Encoding::Utf16BeNoBom,
                decode_utf16(bytes, Encoding::Utf16BeNoBom)?,
            ),
        },
        Encoding::Windows1252 | Encoding::Iso8859_1 | Encoding::Iso8859_15 => {
            (encoding, crate::legacy::decode(encoding, bytes))
        }
    })
}

/// Line endings of decoded text: detect the style, normalize to `\n`.
fn finish(raw: String, encoding: Encoding) -> Decoded {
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
            raw: false,
        },
    }
}

/// The first character of a text that an encoding cannot represent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unencodable {
    /// The character that cannot be written.
    pub ch: char,
    /// Line of the character, counted from 1 (lines end with `\n`).
    pub line: usize,
    /// Column of the character in characters, counted from 1.
    pub column: usize,
}

/// The first character of `chars` that `encoding` cannot represent (only single-byte encodings have such; UTF-8 and
/// UTF-16 represent every character). Takes characters so that an editor can check its text without copying it.
pub fn first_unencodable(
    chars: impl IntoIterator<Item = char>,
    encoding: Encoding,
    raw: bool,
) -> Option<Unencodable> {
    if !encoding.is_single_byte() {
        return None;
    }
    let (mut line, mut column) = (1usize, 1usize);
    for ch in chars {
        // With `raw` the two symbols are written as NUL and CR, which every single-byte encoding has.
        if !(raw && matches!(ch, RAW_NUL | RAW_CR))
            && crate::legacy::encode_char(encoding, ch).is_none()
        {
            return Some(Unencodable { ch, line, column });
        }
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    None
}

/// [`first_unencodable`] for a string.
pub fn unencodable(text: &str, encoding: Encoding) -> Option<Unencodable> {
    first_unencodable(text.chars(), encoding, false)
}

/// Encode text (with `\n` line breaks) back into bytes using `format`. Fails (and loses nothing) if the text has a
/// character the encoding cannot represent; check with [`unencodable`] first to offer another encoding.
pub fn encode(text: &str, format: TextFormat) -> Result<Vec<u8>, Unencodable> {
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
    // A file opened anyway: the symbols stand for NUL and CR bytes.
    let body: std::borrow::Cow<'_, str> = if format.raw && body.contains([RAW_NUL, RAW_CR]) {
        body.replace(RAW_NUL, "\0").replace(RAW_CR, "\r").into()
    } else {
        body
    };
    Ok(match format.encoding {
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
        enc @ (Encoding::Windows1252 | Encoding::Iso8859_1 | Encoding::Iso8859_15) => {
            let mut v = Vec::with_capacity(body.len());
            for ch in body.chars() {
                match crate::legacy::encode_char(enc, ch) {
                    Some(b) => v.push(b),
                    None => {
                        return Err(first_unencodable(text.chars(), enc, format.raw).unwrap_or(
                            Unencodable {
                                ch,
                                line: 0,
                                column: 0,
                            },
                        ));
                    }
                }
            }
            v
        }
    })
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
        assert_eq!(encode(&t, f).unwrap(), src.as_bytes());
    }

    #[test]
    fn mixed_normalizes_to_majority() {
        let (t, f) = text_of(decode(b"a\r\nb\r\nc\n"));
        assert_eq!(f.line_ending, LineEnding::Mixed);
        assert!(f.save_crlf);
        assert_eq!(encode(&t, f).unwrap(), b"a\r\nb\r\nc\r\n");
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
                    raw: false,
                },
            ),
            encode(
                "äö€𝄞\nx",
                TextFormat {
                    encoding: Encoding::Utf16Be,
                    ..Default::default()
                },
            ),
        ]
        .map(Result::unwrap)
        {
            let (t, f) = text_of(decode(&src));
            assert_eq!(encode(&t, f).unwrap(), src);
            assert!(t.contains("äö€𝄞"));
        }
    }

    #[test]
    fn binary_detection() {
        assert_eq!(decode(b"ab\0cd"), Decoded::Binary);
        assert_eq!(decode(&[0xFF, 0x00, 0xC3, 0x28]), Decoded::Binary);
        // Invalid UTF-8 after a UTF-8 BOM stays binary (no guess past a BOM). Without a BOM, `C3 28` is now
        // plausible Windows-1252 text ("Ã("): see `windows_1252_is_detected`.
        assert_eq!(decode(&[0xEF, 0xBB, 0xBF, 0xC3, 0x28]), Decoded::Binary);
        assert_eq!(decode(&[0xFF, 0xFE, 0x41]), Decoded::Binary); // odd UTF-16 length
    }

    /// A Windows-1252/Latin-1 file as the user had it: German umlauts, CRLF.
    const LATIN1_README: &[u8] =
        b"Neue Funktion hinzugef\xFCgt.\r\n\xC4nderungen f\xFCr Gr\xF6\xDFe \x80 5,00\r\n\x84Zitat\x93\r\n";

    #[test]
    fn windows_1252_is_detected() {
        let (t, f) = text_of(decode(LATIN1_README));
        assert_eq!(f.encoding, Encoding::Windows1252);
        assert_eq!(f.line_ending, LineEnding::Crlf);
        assert_eq!(
            t,
            "Neue Funktion hinzugefügt.\nÄnderungen für Größe € 5,00\n„Zitat“\n"
        );
        assert_eq!(
            encode(&t, f).unwrap(),
            LATIN1_README,
            "byte-exact round trip"
        );
        // Edited text keeps the encoding.
        let edited = t.replace("Größe", "Maß");
        let bytes = encode(&edited, f).unwrap();
        assert!(bytes.windows(4).any(|w| w == b"Ma\xDF "));
        let (t2, f2) = text_of(decode(&bytes));
        assert_eq!((t2, f2), (edited, f));
        // Short, too.
        let (t, f) = text_of(decode(&[0xC3, 0x28]));
        assert_eq!((t.as_str(), f.encoding), ("Ã(", Encoding::Windows1252));
        // A DOS end-of-file mark and a stray control character are tolerated.
        let (_, f) = text_of(decode(b"Gr\xFC\xDFe\r\n\x1A"));
        assert_eq!(f.encoding, Encoding::Windows1252);
        let (_, f) = text_of(decode(b"Gr\xFC\xDFe \x01 x"));
        assert_eq!(f.encoding, Encoding::Windows1252);
    }

    #[test]
    fn every_byte_round_trips_in_single_byte_encodings() {
        let all: Vec<u8> = (0..=255u8).collect();
        for enc in [
            Encoding::Windows1252,
            Encoding::Iso8859_1,
            Encoding::Iso8859_15,
        ] {
            let (t, f) = text_of(decode_as(&all, enc).unwrap());
            assert_eq!(f.encoding, enc);
            assert_eq!(encode(&t, f).unwrap(), all, "{enc:?}");
        }
        // With CRLF line endings, too.
        let crlf = b"a\xE4\r\nb\x80\r\n".to_vec();
        let (t, f) = text_of(decode_as(&crlf, Encoding::Windows1252).unwrap());
        assert_eq!(t, "aä\nb€\n");
        assert_eq!(encode(&t, f).unwrap(), crlf);
    }

    #[test]
    fn binary_without_nul_stays_binary() {
        // Pseudo-random bytes (compressed or encrypted data) without NUL bytes: many control characters.
        let mut x = 0x2545_F491_u32;
        let random: Vec<u8> = (0..4096)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 24) as u8
            })
            .map(|b| if b == 0 { 1 } else { b })
            .collect();
        assert!(!looks_like_single_byte_text(&random));
        assert_eq!(decode(&random), Decoded::Binary);
        // A PDF-like file: a text head, then a compressed stream.
        let mut pdf = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n1 0 obj\n<< /Length 4000 /Filter /FlateDecode >>\nstream\n"
            .to_vec();
        pdf.extend_from_slice(&random);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        assert_eq!(decode(&pdf), Decoded::Binary);
        // Control characters only.
        assert_eq!(decode(&[0x01, 0x02, 0x03, 0xFF]), Decoded::Binary);
        // A NUL far behind the start (beyond the 8 KiB sniff of UTF-8) with Latin-1 text before it.
        let mut late_nul = b"Gr\xFC\xDFe ".repeat(3000);
        late_nul.push(0);
        assert_eq!(decode(&late_nul), Decoded::Binary);
    }

    #[test]
    fn decode_as_keeps_a_bom_and_refuses_invalid_unicode() {
        let (t, f) = text_of(decode_as(b"\xEF\xBB\xBFa\xC3\xA4", Encoding::Utf8).unwrap());
        assert_eq!((t.as_str(), f.encoding), ("aä", Encoding::Utf8Bom));
        let (_, f) = text_of(decode_as(b"plain", Encoding::Utf8Bom).unwrap());
        assert_eq!(f.encoding, Encoding::Utf8);
        assert_eq!(decode_as(LATIN1_README, Encoding::Utf8), None);
        let le = [0xFF, 0xFE, b'a', 0];
        let (t, f) = text_of(decode_as(&le, Encoding::Utf16Le).unwrap());
        assert_eq!((t.as_str(), f.encoding), ("a", Encoding::Utf16Le));
        assert_eq!(encode(&t, f).unwrap(), le);
        let (t, f) = text_of(decode_as(&[0, b'a', 0, b'b'], Encoding::Utf16Be).unwrap());
        assert_eq!((t.as_str(), f.encoding), ("ab", Encoding::Utf16BeNoBom));
        assert_eq!(decode_as(&[b'a', 0, b'b'], Encoding::Utf16Le), None); // odd length
        // The Latin-1 file read as ISO-8859-15: 0x80 stays a C1 control, the umlauts are the same.
        let (t, f) = text_of(decode_as(LATIN1_README, Encoding::Iso8859_15).unwrap());
        assert_eq!(f.encoding, Encoding::Iso8859_15);
        assert!(t.contains("Größe \u{80} 5,00"));
        assert_eq!(encode(&t, f).unwrap(), LATIN1_README);
    }

    #[test]
    fn unencodable_characters_are_found_not_dropped() {
        let latin1 = TextFormat {
            encoding: Encoding::Iso8859_1,
            ..Default::default()
        };
        let text = "äöü\nPreis: 5 €\n";
        let u = unencodable(text, Encoding::Iso8859_1).unwrap();
        assert_eq!((u.ch, u.line, u.column), ('€', 2, 10));
        assert_eq!(encode(text, latin1), Err(u));
        assert_eq!(unencodable(text, Encoding::Windows1252), None);
        assert_eq!(unencodable(text, Encoding::Iso8859_15), None);
        assert_eq!(
            unencodable("a → b", Encoding::Windows1252).map(|u| u.ch),
            Some('→')
        );
        assert_eq!(
            unencodable("𝄞", Encoding::Iso8859_15).map(|u| u.ch),
            Some('𝄞')
        );
        assert_eq!(unencodable("𝄞 → €", Encoding::Utf8), None);
        assert_eq!(unencodable("x", Encoding::Utf16LeNoBom), None);
        // Line counting with CRLF in the text: the column counts characters.
        let u = first_unencodable("ab\r\n€".chars(), Encoding::Iso8859_1, false).unwrap();
        assert_eq!((u.line, u.column), (2, 1));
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
            assert_eq!(
                encode(&t, f).unwrap(),
                src,
                "saving keeps the encoding, adds no BOM"
            );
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

    #[test]
    fn raw_files_round_trip_byte_for_byte() {
        // Every byte, NULs, mixed line endings and a lone CR.
        let mut bytes: Vec<u8> = (0..=255u8).collect();
        bytes.extend_from_slice(b"a\r\nb\nc\rd\0\0e\r\n");
        for enc in [
            Encoding::Windows1252,
            Encoding::Iso8859_1,
            Encoding::Iso8859_15,
        ] {
            let (t, f) = text_of(decode_raw(&bytes, enc).unwrap());
            assert!(f.raw && !f.save_crlf);
            assert!(!t.contains(['\0', '\r']));
            assert!(t.contains("a\u{240D}\nb\nc\u{240D}d\u{2400}\u{2400}e"));
            assert_eq!(encode(&t, f).unwrap(), bytes, "{enc:?}");
            // Edited: the rest stays the same bytes.
            let edited = t.replacen('b', "B", 1);
            let out = encode(&edited, f).unwrap();
            assert_eq!(out.len(), bytes.len());
            assert_eq!(out.iter().zip(&bytes).filter(|(a, b)| a != b).count(), 1);
            // The symbols are no unencodable characters in this mode, but they are without it.
            assert_eq!(first_unencodable(t.chars(), enc, true), None);
            assert_eq!(
                first_unencodable("\u{2400}".chars(), enc, false).map(|u| u.ch),
                Some(RAW_NUL)
            );
        }
        // UTF-8 bytes with NUL and CR.
        let utf8 = "x\0y\r\nä".as_bytes();
        let (t, f) = text_of(decode_raw(utf8, Encoding::Utf8).unwrap());
        assert_eq!(t, "x\u{2400}y\u{240D}\nä");
        assert_eq!(encode(&t, f).unwrap(), utf8);
        // A file that already contains a symbol cannot be opened like this (it would come back as NUL).
        assert_eq!(decode_raw("a\u{2400}".as_bytes(), Encoding::Utf8), None);
        // Invalid UTF-8 stays refused.
        assert_eq!(decode_raw(b"\xFF\0", Encoding::Utf8), None);
    }
}
