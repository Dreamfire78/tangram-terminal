//! [`Replay`]: which parts of a backend's output are old output played again.
//!
//! A durable session keeps its last output and plays it again after every attach. Queries in it (device attributes,
//! cursor position, colours, ...) were asked by programs that got their answer long ago or gave up waiting: answered
//! again, the answers would end up in the input line of the shell that runs now. So the source says which of
//! its bytes are a replay, and the terminal answers only the rest.

use std::collections::VecDeque;
use std::sync::Mutex;

use crate::lock;

/// The account of an output stream: the source announces every piece ([`Replay::announce`]) before it hands the
/// bytes on, the reader of the stream takes the pieces off in the same order ([`Replay::take`]).
#[derive(Debug, Default)]
pub struct Replay {
    /// Lengths of the pieces not taken yet and whether they are a replay; neighbours differ.
    runs: Mutex<VecDeque<(usize, bool)>>,
}

impl Replay {
    /// The next `len` bytes of the stream are a replay (`replayed`) or live output. Call it before the bytes can
    /// be read.
    pub fn announce(&self, len: usize, replayed: bool) {
        if len == 0 {
            return;
        }
        let mut runs = lock(&self.runs);
        match runs.back_mut() {
            Some((n, r)) if *r == replayed => *n += len,
            _ => runs.push_back((len, replayed)),
        }
    }

    /// Takes the first of the `len` bytes just read: how many are of one kind, and whether they are a replay.
    /// Bytes nobody announced are live.
    pub fn take(&self, len: usize) -> (usize, bool) {
        let mut runs = lock(&self.runs);
        let Some((left, replayed)) = runs.front_mut() else {
            return (len, false);
        };
        let (n, replayed) = (len.min(*left), *replayed);
        *left -= n;
        if *left == 0 {
            runs.pop_front();
        }
        (n, replayed)
    }
}

/// Cuts `bytes`, just read from a stream with the account `replay` (`None`: all live), into pieces of one kind.
pub fn split_replay<'a>(
    replay: Option<&'a Replay>,
    mut bytes: &'a [u8],
) -> impl Iterator<Item = (&'a [u8], bool)> {
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        let (n, replayed) = replay.map_or((bytes.len(), false), |r| r.take(bytes.len()));
        let (piece, rest) = bytes.split_at(n);
        bytes = rest;
        Some((piece, replayed))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_are_cut_where_the_kind_changes_however_they_are_read() {
        let r = Replay::default();
        r.announce(3, true);
        r.announce(0, false);
        r.announce(2, true);
        r.announce(4, false);
        let cut = |bytes: &'static [u8]| -> Vec<(&[u8], bool)> {
            split_replay(Some(&r), bytes).collect()
        };
        assert_eq!(cut(b"ab"), [(&b"ab"[..], true)]);
        assert_eq!(cut(b"cdeFG"), [(&b"cde"[..], true), (&b"FG"[..], false)]);
        assert_eq!(cut(b"HI"), [(&b"HI"[..], false)]);
        // Not announced: live.
        assert_eq!(cut(b"JK"), [(&b"JK"[..], false)]);
        r.announce(1, true);
        assert_eq!(cut(b"l"), [(&b"l"[..], true)]);
        assert_eq!(split_replay(None, b"xy").count(), 1);
    }
}
