//! Output ring of a durable session: keeps the last `capacity` bytes a shell wrote, addressed by
//! absolute stream offsets (bytes since the session started). A client that reattaches says up to which offset it
//! has seen the output; the ring returns what came after, or reports a gap when that part was already dropped.
//!
//! Platform-neutral so its logic is tested on every host; the spike daemon (Unix) uses it.

/// Bounded byte ring with absolute offsets. Memory grows lazily up to `capacity`.
#[derive(Debug)]
pub struct OutputRing {
    buf: Vec<u8>,
    capacity: usize,
    /// Index in `buf` of the oldest byte once the ring is full (`buf.len() == capacity`); 0 before.
    head: usize,
    /// Total bytes ever pushed = offset just after the newest byte.
    written: u64,
}

/// Result of [`OutputRing::read_from`].
#[derive(Debug, PartialEq, Eq)]
pub struct ReadFrom {
    /// Offset of the first byte in `data`.
    pub offset: u64,
    /// True when the requested offset was older than the ring: bytes between it and `offset` are lost.
    pub gap: bool,
    /// The bytes from `offset` on.
    pub data: Vec<u8>,
}

impl OutputRing {
    /// A ring that keeps at most `capacity` bytes (at least 1).
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: Vec::new(),
            capacity: capacity.max(1),
            head: 0,
            written: 0,
        }
    }

    /// Largest number of bytes the ring holds.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Bytes currently held (≤ capacity).
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Whether the ring holds no byte.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Offset just after the newest byte (total bytes pushed so far).
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Offset of the oldest byte still held.
    pub fn oldest(&self) -> u64 {
        self.written - self.buf.len() as u64
    }

    /// Appends output; drops the oldest bytes when the ring is full.
    pub fn push(&mut self, data: &[u8]) {
        self.push_evicting(data, |_| {});
    }

    /// Like [`Self::push`], and hands every byte that leaves the ring (or never enters it, for a chunk larger
    /// than the ring) to `evicted`, oldest first (the mode track follows them).
    pub fn push_evicting(&mut self, data: &[u8], mut evicted: impl FnMut(&[u8])) {
        let overflow = (self.buf.len() + data.len()).saturating_sub(self.capacity);
        if overflow > 0 {
            // First what is held now, then the head of `data` that cannot stay.
            let held = overflow.min(self.buf.len());
            if held > 0 {
                let (older, newer) = self.buf.split_at(self.head);
                let first = newer.len().min(held);
                evicted(&newer[..first]);
                if held > first {
                    evicted(&older[..held - first]);
                }
            }
            if overflow > held {
                evicted(&data[..overflow - held]);
            }
        }
        self.written += data.len() as u64;
        // Only the last `capacity` bytes of a large chunk can survive.
        let data = if data.len() > self.capacity {
            &data[data.len() - self.capacity..]
        } else {
            data
        };
        // Fill the lazily grown part first.
        let room = self.capacity - self.buf.len();
        let (fill, rest) = data.split_at(room.min(data.len()));
        self.buf.extend_from_slice(fill);
        // Then overwrite from `head`, wrapping at the end.
        let mut rest = rest;
        while !rest.is_empty() {
            let n = (self.capacity - self.head).min(rest.len());
            self.buf[self.head..self.head + n].copy_from_slice(&rest[..n]);
            self.head = (self.head + n) % self.capacity;
            rest = &rest[n..];
        }
    }

    /// Bytes from `offset` on (at most `max`). An offset older than the ring starts at [`Self::oldest`] with
    /// `gap = true`; an offset at or beyond [`Self::written`] returns no data.
    pub fn read_from(&self, offset: u64, max: usize) -> ReadFrom {
        let oldest = self.oldest();
        let gap = offset < oldest;
        let start = offset.clamp(oldest, self.written);
        // `start - oldest` ≤ len ≤ capacity, so it fits in usize.
        let skip = usize::try_from(start - oldest).unwrap_or(usize::MAX);
        let avail = self.buf.len().saturating_sub(skip);
        let take = avail.min(max);
        let mut data = Vec::with_capacity(take);
        if take > 0 {
            // Logical order: buf[head..] then buf[..head] (head is 0 until the ring is full).
            let (older, newer) = self.buf.split_at(self.head);
            let first = newer.len();
            if skip < first {
                let n = (first - skip).min(take);
                data.extend_from_slice(&newer[skip..skip + n]);
                data.extend_from_slice(&older[..take - n]);
            } else {
                let s = skip - first;
                data.extend_from_slice(&older[s..s + take]);
            }
        }
        ReadFrom {
            offset: start,
            gap,
            data,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(r: &OutputRing) -> Vec<u8> {
        r.read_from(0, usize::MAX).data
    }

    #[test]
    fn empty_ring() {
        let r = OutputRing::new(8);
        assert!(r.is_empty());
        assert_eq!(r.written(), 0);
        assert_eq!(r.oldest(), 0);
        assert_eq!(
            r.read_from(0, 10),
            ReadFrom {
                offset: 0,
                gap: false,
                data: vec![]
            }
        );
    }

    #[test]
    fn grows_lazily_until_capacity() {
        let mut r = OutputRing::new(8);
        r.push(b"abc");
        assert_eq!(r.len(), 3);
        assert_eq!(all(&r), b"abc");
        r.push(b"defgh");
        assert_eq!(r.len(), 8);
        assert_eq!(all(&r), b"abcdefgh");
        assert_eq!(r.oldest(), 0);
    }

    #[test]
    fn wraps_and_drops_oldest() {
        let mut r = OutputRing::new(8);
        r.push(b"abcdef");
        r.push(b"ghij");
        assert_eq!(r.written(), 10);
        assert_eq!(r.oldest(), 2);
        assert_eq!(all(&r), b"cdefghij");
        r.push(b"klmnopq");
        assert_eq!(r.oldest(), 9);
        assert_eq!(all(&r), b"jklmnopq");
    }

    #[test]
    fn chunk_larger_than_capacity_keeps_tail() {
        let mut r = OutputRing::new(4);
        r.push(b"xy");
        r.push(b"0123456789");
        assert_eq!(r.written(), 12);
        assert_eq!(r.oldest(), 8);
        assert_eq!(all(&r), b"6789");
    }

    #[test]
    fn read_from_offsets() {
        let mut r = OutputRing::new(8);
        r.push(b"abcdefghij"); // holds cdefghij, offsets 2..10
        // inside the ring, across the wrap point
        let got = r.read_from(3, usize::MAX);
        assert_eq!(
            (got.offset, got.gap, got.data.as_slice()),
            (3, false, &b"defghij"[..])
        );
        // limited
        let got = r.read_from(4, 3);
        assert_eq!(got.data, b"efg");
        // older than the ring: gap, starts at oldest
        let got = r.read_from(0, usize::MAX);
        assert_eq!(
            (got.offset, got.gap, got.data.as_slice()),
            (2, true, &b"cdefghij"[..])
        );
        // at / beyond the end: nothing
        assert!(r.read_from(10, 5).data.is_empty());
        let got = r.read_from(99, 5);
        assert_eq!((got.offset, got.gap, got.data.len()), (10, false, 0));
    }

    #[test]
    fn evicted_bytes_come_out_in_order() {
        let mut r = OutputRing::new(5);
        let mut gone = Vec::new();
        let mut pushed = Vec::new();
        for (i, chunk) in [&b"ab"[..], b"cde", b"f", b"ghijklm", b"", b"no"]
            .into_iter()
            .enumerate()
        {
            r.push_evicting(chunk, |e| gone.extend_from_slice(e));
            pushed.extend_from_slice(chunk);
            // What left plus what is held is everything, in order.
            let mut joined = gone.clone();
            joined.extend_from_slice(&r.read_from(0, usize::MAX).data);
            assert_eq!(joined, pushed, "after push {i}");
            assert_eq!(gone.len() as u64, r.oldest());
        }
    }

    #[test]
    fn many_small_pushes_match_reference() {
        // Compare with a plain Vec that keeps everything.
        let mut r = OutputRing::new(37);
        let mut reference = Vec::new();
        for i in 0..500u32 {
            let chunk: Vec<u8> = (0..(i % 11)).map(|j| (i * 7 + j) as u8).collect();
            r.push(&chunk);
            reference.extend_from_slice(&chunk);
            assert_eq!(r.written(), reference.len() as u64);
            let keep = reference.len().min(37);
            assert_eq!(all(&r), reference[reference.len() - keep..]);
            // a read starting in the middle
            if keep > 5 {
                let off = r.oldest() + 5;
                let got = r.read_from(off, 9);
                let s = usize::try_from(off).unwrap();
                let e = (s + 9).min(reference.len());
                assert_eq!(got.data, reference[s..e]);
            }
        }
    }
}
