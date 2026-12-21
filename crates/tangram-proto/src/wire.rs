//! Explicit binary encoding: LEB128 varints, zigzag for signed numbers, length-prefixed strings and
//! bytes, one tag per variant. Every decoder checks lengths against the remaining input before allocating.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Decoding failed: the input is truncated, malformed or uses an unknown tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Input ended in the middle of a value.
    Truncated,
    /// A varint is longer than 10 bytes or overflows the target type.
    Overflow,
    /// A length or count is larger than the remaining input.
    Length,
    /// A string is not valid UTF-8.
    Utf8,
    /// A bool byte other than 0/1, or an invalid value (e.g. nanoseconds >= 1e9).
    Invalid(&'static str),
    /// Unknown tag of an enum (`what` names the type).
    UnknownTag {
        /// Name of the enum type.
        what: &'static str,
        /// The tag that was read.
        tag: u64,
    },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Truncated => f.write_str("truncated input"),
            DecodeError::Overflow => f.write_str("integer overflow"),
            DecodeError::Length => f.write_str("length exceeds input"),
            DecodeError::Utf8 => f.write_str("invalid UTF-8"),
            DecodeError::Invalid(w) => write!(f, "invalid value: {w}"),
            DecodeError::UnknownTag { what, tag } => write!(f, "unknown {what} tag {tag}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Result of decoding.
pub type DecodeResult<T> = std::result::Result<T, DecodeError>;

/// Appends encoded values to a byte buffer.
#[derive(Debug, Default)]
pub struct Encoder {
    buf: Vec<u8>,
}

impl Encoder {
    /// An encoder with an empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// The encoded bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Number of bytes written so far.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Whether nothing was written yet.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Writes one byte.
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Writes one byte: 0 or 1.
    pub fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    /// Writes a LEB128 varint (1 to 10 bytes).
    pub fn u64(&mut self, mut v: u64) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.buf.push(byte);
                return;
            }
            self.buf.push(byte | 0x80);
        }
    }

    /// Writes a varint, like [`Encoder::u64`].
    pub fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    /// Writes a varint, like [`Encoder::u64`].
    pub fn u16(&mut self, v: u16) {
        self.u64(u64::from(v));
    }

    /// Writes a varint, like [`Encoder::u64`].
    pub fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    /// Writes a signed number as a zigzag varint.
    pub fn i64(&mut self, v: i64) {
        self.u64(((v << 1) ^ (v >> 63)) as u64);
    }

    /// Writes a signed number as a zigzag varint.
    pub fn i32(&mut self, v: i32) {
        self.i64(i64::from(v));
    }

    /// Writes 4 bytes, little endian.
    pub fn f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes 8 bytes, little endian.
    pub fn f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes the length as a varint, then the bytes.
    pub fn bytes(&mut self, v: &[u8]) {
        self.usize(v.len());
        self.buf.extend_from_slice(v);
    }

    /// Writes a string as length-prefixed UTF-8.
    pub fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }

    /// A length-prefixed part: what `f` writes can later grow by fields at its end without breaking older
    /// readers (they skip the rest of the part, see [`Decoder::nested`]). Used for list elements, which otherwise
    /// could never get new fields.
    pub fn nested(&mut self, f: impl FnOnce(&mut Encoder)) {
        let mut inner = Encoder::new();
        f(&mut inner);
        self.bytes(&inner.buf);
    }

    /// Writes a flag byte (0: none, 1: some), then the value as `f` writes it.
    pub fn opt<T>(&mut self, v: Option<&T>, f: impl FnOnce(&mut Self, &T)) {
        match v {
            None => self.u8(0),
            Some(x) => {
                self.u8(1);
                f(self, x);
            }
        }
    }

    /// Writes a flag byte (0: none, 1: some), then the string.
    pub fn opt_str(&mut self, v: Option<&str>) {
        match v {
            None => self.u8(0),
            Some(s) => {
                self.u8(1);
                self.str(s);
            }
        }
    }

    /// Writes the number of items as a varint, then each item as `f` writes it.
    pub fn list<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Self, &T)) {
        self.usize(items.len());
        for it in items {
            f(self, it);
        }
    }

    /// Seconds (zigzag, may be before 1970) + nanoseconds; round-trips every `SystemTime` exactly.
    pub fn time(&mut self, t: SystemTime) {
        let (secs, nanos) = match t.duration_since(UNIX_EPOCH) {
            Ok(d) => (
                i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
                d.subsec_nanos(),
            ),
            Err(e) => {
                let d = e.duration();
                let mut secs = -i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
                let mut nanos = d.subsec_nanos();
                if nanos > 0 {
                    secs -= 1;
                    nanos = 1_000_000_000 - nanos;
                }
                (secs, nanos)
            }
        };
        self.i64(secs);
        self.u32(nanos);
    }

    /// Writes a flag byte (0: none, 1: some), then the time as [`Encoder::time`] writes it.
    pub fn opt_time(&mut self, t: Option<SystemTime>) {
        match t {
            None => self.u8(0),
            Some(t) => {
                self.u8(1);
                self.time(t);
            }
        }
    }

    /// Writes the whole seconds as a varint, then the nanoseconds.
    pub fn duration(&mut self, d: Duration) {
        self.u64(d.as_secs());
        self.u32(d.subsec_nanos());
    }
}

/// Reads encoded values from a byte slice.
#[derive(Debug)]
pub struct Decoder<'a> {
    buf: &'a [u8],
}

impl<'a> Decoder<'a> {
    /// A decoder that reads `buf` from its start.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    /// Number of bytes not read yet.
    pub fn remaining(&self) -> usize {
        self.buf.len()
    }

    /// Reads one byte.
    pub fn u8(&mut self) -> DecodeResult<u8> {
        let (&b, rest) = self.buf.split_first().ok_or(DecodeError::Truncated)?;
        self.buf = rest;
        Ok(b)
    }

    /// Reads one byte: 0 or 1, anything else is invalid.
    pub fn bool(&mut self) -> DecodeResult<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::Invalid("bool")),
        }
    }

    /// Reads a LEB128 varint of at most 10 bytes.
    pub fn u64(&mut self) -> DecodeResult<u64> {
        let mut v: u64 = 0;
        for i in 0..10 {
            let b = self.u8()?;
            let part = u64::from(b & 0x7f);
            if i == 9 && part > 1 {
                return Err(DecodeError::Overflow);
            }
            v |= part << (7 * i);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(DecodeError::Overflow)
    }

    /// Reads a varint that fits `u32`.
    pub fn u32(&mut self) -> DecodeResult<u32> {
        u32::try_from(self.u64()?).map_err(|_| DecodeError::Overflow)
    }

    /// Reads a varint that fits `u16`.
    pub fn u16(&mut self) -> DecodeResult<u16> {
        u16::try_from(self.u64()?).map_err(|_| DecodeError::Overflow)
    }

    /// Reads a varint that fits `usize`.
    pub fn usize(&mut self) -> DecodeResult<usize> {
        usize::try_from(self.u64()?).map_err(|_| DecodeError::Overflow)
    }

    /// Reads a zigzag varint.
    pub fn i64(&mut self) -> DecodeResult<i64> {
        let v = self.u64()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }

    /// Reads a zigzag varint that fits `i32`.
    pub fn i32(&mut self) -> DecodeResult<i32> {
        i32::try_from(self.i64()?).map_err(|_| DecodeError::Overflow)
    }

    fn take(&mut self, n: usize) -> DecodeResult<&'a [u8]> {
        if n > self.buf.len() {
            return Err(DecodeError::Length);
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> DecodeResult<[u8; N]> {
        if self.buf.len() < N {
            return Err(DecodeError::Truncated);
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.buf[..N]);
        self.buf = &self.buf[N..];
        Ok(out)
    }

    /// Reads 4 bytes, little endian.
    pub fn f32(&mut self) -> DecodeResult<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    /// Reads 8 bytes, little endian.
    pub fn f64(&mut self) -> DecodeResult<f64> {
        Ok(f64::from_le_bytes(self.array()?))
    }

    /// Reads a length as a varint, then that many bytes; the length is checked against the remaining input before anything is allocated.
    pub fn bytes(&mut self) -> DecodeResult<Vec<u8>> {
        let n = self.usize()?;
        Ok(self.take(n)?.to_vec())
    }

    /// Reads a part written by [`Encoder::nested`]; bytes of the part that `f` does not read are skipped.
    pub fn nested<T>(
        &mut self,
        f: impl FnOnce(&mut Decoder<'a>) -> DecodeResult<T>,
    ) -> DecodeResult<T> {
        let n = self.usize()?;
        let part = self.take(n)?;
        f(&mut Decoder::new(part))
    }

    /// Reads length-prefixed UTF-8.
    pub fn str(&mut self) -> DecodeResult<String> {
        let n = self.usize()?;
        let raw = self.take(n)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| DecodeError::Utf8)
    }

    /// Reads a flag byte; if it is 1, the value as `f` reads it.
    pub fn opt<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> DecodeResult<T>,
    ) -> DecodeResult<Option<T>> {
        match self.u8()? {
            0 => Ok(None),
            1 => f(self).map(Some),
            _ => Err(DecodeError::Invalid("option")),
        }
    }

    /// Reads a flag byte; if it is 1, a string.
    pub fn opt_str(&mut self) -> DecodeResult<Option<String>> {
        self.opt(Self::str)
    }

    /// A list; every element takes at least one byte, so the count is checked against the remaining input.
    pub fn list<T>(
        &mut self,
        mut f: impl FnMut(&mut Self) -> DecodeResult<T>,
    ) -> DecodeResult<Vec<T>> {
        let n = self.usize()?;
        if n > self.buf.len() {
            return Err(DecodeError::Length);
        }
        // The count is bounded by the input bytes, but an element can be much larger than one byte in memory.
        let mut out = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            out.push(f(self)?);
        }
        Ok(out)
    }

    /// Reads a time written by [`Encoder::time`].
    pub fn time(&mut self) -> DecodeResult<SystemTime> {
        let secs = self.i64()?;
        let nanos = self.u32()?;
        if nanos >= 1_000_000_000 {
            return Err(DecodeError::Invalid("nanoseconds"));
        }
        let t = if secs >= 0 {
            UNIX_EPOCH.checked_add(Duration::new(secs.unsigned_abs(), nanos))
        } else {
            UNIX_EPOCH
                .checked_sub(Duration::from_secs(secs.unsigned_abs()))
                .and_then(|t| t.checked_add(Duration::from_nanos(u64::from(nanos))))
        };
        t.ok_or(DecodeError::Invalid("time out of range"))
    }

    /// Reads a flag byte; if it is 1, a time.
    pub fn opt_time(&mut self) -> DecodeResult<Option<SystemTime>> {
        self.opt(Self::time)
    }

    /// Reads a duration written by [`Encoder::duration`].
    pub fn duration(&mut self) -> DecodeResult<Duration> {
        let secs = self.u64()?;
        let nanos = self.u32()?;
        if nanos >= 1_000_000_000 {
            return Err(DecodeError::Invalid("nanoseconds"));
        }
        Ok(Duration::new(secs, nanos))
    }
}

/// A type with a wire form.
pub trait Wire: Sized {
    /// Appends the value to `e`.
    fn encode(&self, e: &mut Encoder);
    /// Reads a value from `d`; fails with a [`DecodeError`] if the input is truncated or malformed.
    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self>;

    /// Encode into a fresh buffer.
    fn to_bytes(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        self.encode(&mut e);
        e.into_bytes()
    }

    /// Decode a whole message; trailing bytes are ignored (fields appended by a newer peer).
    fn from_bytes(buf: &[u8]) -> DecodeResult<Self> {
        Self::decode(&mut Decoder::new(buf))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn nested_parts_skip_unknown_trailing_fields() {
        let mut e = Encoder::new();
        e.nested(|e| {
            e.u32(7);
            e.str("new field");
        });
        e.u8(9);
        let b = e.into_bytes();
        let mut d = Decoder::new(&b);
        assert_eq!(d.nested(|d| d.u32()).unwrap(), 7, "older reader");
        assert_eq!(d.u8().unwrap(), 9, "the next value is found");
        assert_eq!(d.remaining(), 0);
        let mut d = Decoder::new(&b);
        assert_eq!(
            d.nested(|d| Ok((d.u32()?, d.str()?))).unwrap().1,
            "new field"
        );
        assert!(
            Decoder::new(&[5, 1]).nested(|d| d.u8()).is_err(),
            "length checked"
        );
    }

    #[test]
    fn varints_roundtrip_and_edges() {
        for v in [
            0u64,
            1,
            127,
            128,
            300,
            u32::MAX as u64,
            u64::MAX - 1,
            u64::MAX,
        ] {
            let mut e = Encoder::new();
            e.u64(v);
            let b = e.into_bytes();
            assert!(b.len() <= 10);
            assert_eq!(Decoder::new(&b).u64().unwrap(), v);
        }
        for v in [0i64, -1, 1, i64::MIN, i64::MAX, -300] {
            let mut e = Encoder::new();
            e.i64(v);
            assert_eq!(Decoder::new(&e.into_bytes()).i64().unwrap(), v);
        }
        // 11 continuation bytes / overflow in the 10th byte.
        assert_eq!(Decoder::new(&[0xff; 11]).u64(), Err(DecodeError::Overflow));
        let mut over = vec![0xff; 9];
        over.push(0x02);
        assert_eq!(Decoder::new(&over).u64(), Err(DecodeError::Overflow));
        assert_eq!(Decoder::new(&[0x80]).u64(), Err(DecodeError::Truncated));
        let mut e = Encoder::new();
        e.u64(70_000);
        assert_eq!(
            Decoder::new(&e.into_bytes()).u16(),
            Err(DecodeError::Overflow)
        );
    }

    #[test]
    fn strings_bytes_and_lengths() {
        let mut e = Encoder::new();
        e.str("grüße");
        e.bytes(&[0, 1, 2]);
        e.opt_str(None);
        e.opt_str(Some("x"));
        e.list(&[1u32, 2, 3], |e, v| e.u32(*v));
        let b = e.into_bytes();
        let mut d = Decoder::new(&b);
        assert_eq!(d.str().unwrap(), "grüße");
        assert_eq!(d.bytes().unwrap(), [0, 1, 2]);
        assert_eq!(d.opt_str().unwrap(), None);
        assert_eq!(d.opt_str().unwrap().as_deref(), Some("x"));
        assert_eq!(d.list(Decoder::u32).unwrap(), [1, 2, 3]);
        assert_eq!(d.remaining(), 0);

        // Length larger than the input must fail before allocating.
        let mut e = Encoder::new();
        e.u64(u64::from(u32::MAX));
        let b = e.into_bytes();
        assert_eq!(Decoder::new(&b).bytes(), Err(DecodeError::Length));
        assert_eq!(Decoder::new(&b).list(Decoder::u8), Err(DecodeError::Length));
        // Invalid UTF-8 and bool.
        assert_eq!(Decoder::new(&[2, 0xff, 0xfe]).str(), Err(DecodeError::Utf8));
        assert_eq!(Decoder::new(&[2]).bool(), Err(DecodeError::Invalid("bool")));
        assert_eq!(Decoder::new(&[]).f64(), Err(DecodeError::Truncated));

        // A count that fits the input bytes but not the elements fails without a huge reservation.
        let mut e = Encoder::new();
        e.u64(1 << 16);
        let mut b = e.into_bytes();
        b.resize(b.len() + (1 << 16), 0);
        let r = Decoder::new(&b).list(|d| Ok((d.str()?, d.str()?, d.u64()?, d.u64()?)));
        assert_eq!(r, Err(DecodeError::Truncated));
    }

    #[test]
    fn time_is_exact_including_before_epoch() {
        let times = [
            UNIX_EPOCH,
            UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789),
            UNIX_EPOCH - Duration::new(5, 1),
            UNIX_EPOCH - Duration::new(0, 999_999_999),
            UNIX_EPOCH - Duration::from_secs(86_400 * 365 * 300),
            SystemTime::now(),
        ];
        for t in times {
            let mut e = Encoder::new();
            e.time(t);
            assert_eq!(Decoder::new(&e.into_bytes()).time().unwrap(), t, "{t:?}");
        }
        let mut e = Encoder::new();
        e.i64(1);
        e.u32(1_000_000_000);
        assert!(Decoder::new(&e.into_bytes()).time().is_err());
        let d = Duration::new(3, 250_000_000);
        let mut e = Encoder::new();
        e.duration(d);
        assert_eq!(Decoder::new(&e.into_bytes()).duration().unwrap(), d);
    }
}
