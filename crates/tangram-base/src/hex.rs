//! Hex encoding (lower case, no separators) and strict decoding.
//!
//! Decoding accepts exactly the digits `0-9`, `a-f` and `A-F`: no sign, no separators, no white space.

const DIGITS: &[u8; 16] = b"0123456789abcdef";

/// `data` as lower-case hex without separators.
pub fn encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 2);
    encode_into(&mut s, data);
    s
}

/// Appends `data` as lower-case hex to `out` (for a buffer the caller controls, e.g. one that is wiped later).
pub fn encode_into(out: &mut String, data: &[u8]) {
    out.reserve(data.len() * 2);
    for b in data {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
    }
}

/// The bytes of a hex string (either case); `None` for an odd length or any other character.
pub fn decode(s: &str) -> Option<Vec<u8>> {
    let s = s.as_bytes();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    s.as_chunks::<2>()
        .0
        .iter()
        .map(|&[hi, lo]| pair(hi, lo))
        .collect()
}

/// Decodes exactly `out.len()` bytes into `out`; `None` (and `out` partly written) when `s` has another length or a
/// character that is no hex digit.
pub fn decode_into(s: &str, out: &mut [u8]) -> Option<()> {
    let s = s.as_bytes();
    if s.len() != out.len() * 2 {
        return None;
    }
    for (o, &[hi, lo]) in out.iter_mut().zip(s.as_chunks::<2>().0) {
        *o = pair(hi, lo)?;
    }
    Some(())
}

fn pair(hi: u8, lo: u8) -> Option<u8> {
    Some((digit(hi)? << 4) | digit(lo)?)
}

fn digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_lower_case_without_separators() {
        assert_eq!(encode(&[]), "");
        assert_eq!(encode(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
        let mut s = String::from("x:");
        encode_into(&mut s, &[0xde, 0xad]);
        assert_eq!(s, "x:dead");
    }

    #[test]
    fn decodes_both_cases() {
        assert_eq!(decode(""), Some(vec![]));
        assert_eq!(decode("000fA5Ff"), Some(vec![0x00, 0x0f, 0xa5, 0xff]));
    }

    #[test]
    fn round_trip_of_all_bytes() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(decode(&encode(&all)), Some(all));
    }

    #[test]
    fn rejects_anything_but_digits() {
        for bad in [
            "0", "abc", "0g", "+f", "-1", " 1", "1 ", "0x00", "a:b0", "ää",
        ] {
            assert_eq!(decode(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn decode_into_needs_the_exact_length() {
        let mut out = [0u8; 2];
        assert_eq!(decode_into("beef", &mut out), Some(()));
        assert_eq!(out, [0xbe, 0xef]);
        assert_eq!(decode_into("bee", &mut out), None);
        assert_eq!(decode_into("beefbe", &mut out), None);
        assert_eq!(decode_into("be+f", &mut out), None);
    }
}
