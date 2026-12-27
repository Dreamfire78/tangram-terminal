//! [`MarkFilter`]: takes the markers of `tt sudo` / `tt su` ([`tangram_proto::switch`]) out of the output of a durable
//! session and hands on those that may be used.
//!
//! Everything in the output is written by programs nobody vouches for, and a session replays old output after every
//! attach. So a marker counts only if it has exactly the helper's form **and** its first byte was written after the
//! attach; the rest is dropped. What it leads to is checked again on the target (`tangram-helper bridge`).

use tangram_proto::switch::{MARKER, MARKER_END, Prompt, Ready};

/// Longest text between [`MARKER`] and [`MARKER_END`]. Longer: not a marker, the bytes are passed on.
const MAX_BODY: usize = 256;

/// What became of a piece of output.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Filtered {
    /// The output for the terminal, without markers.
    pub bytes: Vec<u8>,
    /// Markers written after the attach, in their order.
    pub ready: Vec<Ready>,
    /// Password prompts of `tt sudo` / `tt su`, likewise.
    pub prompts: Vec<Prompt>,
}

/// The filter of one session; lives as long as the block shows it, also across reconnects.
#[derive(Default)]
pub struct MarkFilter {
    /// The end of the output so far that may be the start of a marker.
    held: Vec<u8>,
    /// Offset of the first byte of `held`.
    held_at: u64,
    /// Offset of the first byte that is no replay; `None` before the first attach: nothing counts.
    live: Option<u64>,
}

impl MarkFilter {
    /// A new attach: output starts at `start`, everything before `written` is a replay
    /// (`tangram_proto::session::AttachStart`).
    pub fn attached(&mut self, start: u64, written: u64) {
        if self.held_at + self.held.len() as u64 != start {
            // Output is missing or repeated: the piece held back has no continuation.
            self.held.clear();
        }
        self.live = Some(written);
    }

    /// The next piece of output, whose first byte has `offset`.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Filtered {
        if self.held.is_empty() && !bytes.contains(&0x1b) {
            return Filtered {
                bytes,
                ..Filtered::default()
            };
        }
        let at = if self.held.is_empty() {
            offset
        } else {
            self.held_at
        };
        let mut all = std::mem::take(&mut self.held);
        all.extend_from_slice(&bytes);
        let mut out = Filtered::default();
        let mut rest = all.as_slice();
        while let Some(esc) = rest.iter().position(|b| *b == 0x1b) {
            out.bytes.extend_from_slice(&rest[..esc]);
            rest = &rest[esc..];
            let start = at + (all.len() - rest.len()) as u64;
            match look(rest) {
                Look::Other(n) => {
                    out.bytes.extend_from_slice(&rest[..n]);
                    rest = &rest[n..];
                }
                Look::Marker(body) => {
                    if self.live.is_some_and(|live| start >= live)
                        && let Ok(body) = std::str::from_utf8(body)
                    {
                        out.ready.extend(Ready::parse(body));
                        out.prompts.extend(Prompt::parse(body));
                    }
                    rest = &rest[MARKER.len() + body.len() + MARKER_END.len_utf8()..];
                }
                Look::Unfinished => {
                    self.held = rest.to_vec();
                    self.held_at = start;
                    return out;
                }
            }
        }
        out.bytes.extend_from_slice(rest);
        out
    }

    /// The output is over: what was held back and is no marker.
    pub fn finish(&mut self) -> Vec<u8> {
        let held = std::mem::take(&mut self.held);
        if held.starts_with(MARKER.as_bytes()) {
            Vec::new()
        } else {
            held
        }
    }
}

enum Look<'a> {
    /// So many bytes are no marker.
    Other(usize),
    /// A whole marker with this text.
    Marker(&'a [u8]),
    /// The start of a marker, maybe.
    Unfinished,
}

/// What `s`, which starts with ESC, is.
fn look(s: &[u8]) -> Look<'_> {
    let marker = MARKER.as_bytes();
    let Some(rest) = s.strip_prefix(marker) else {
        return if marker.starts_with(s) {
            Look::Unfinished
        } else {
            Look::Other(1)
        };
    };
    match rest
        .iter()
        .take(MAX_BODY + 1)
        .position(|b| !(0x20..0x7f).contains(b))
    {
        Some(n) if char::from(rest[n]) == MARKER_END => Look::Marker(&rest[..n]),
        None if rest.len() <= MAX_BODY => Look::Unfinished,
        _ => Look::Other(marker.len()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tangram_proto::switch::{SwitchVia, password_marker};

    fn ready(n: u8) -> Ready {
        Ready {
            socket: format!("/tmp/tangram-tts.{:016x}/b.sock", n),
            uid: 1000 + u32::from(n),
            secret: format!("{n:02x}").repeat(32),
        }
    }

    fn live() -> MarkFilter {
        let mut f = MarkFilter::default();
        f.attached(0, 0);
        f
    }

    #[test]
    fn markers_are_taken_out_however_the_output_is_cut() {
        let (a, b) = (ready(1), ready(2));
        let text = format!(
            "one\x1b[31mred{}two{}{}\x1b]0;title\x07end",
            a.to_marker(),
            password_marker("00ff", SwitchVia::Su, "ora"),
            b.to_marker()
        );
        for size in [1, 2, 3, 7, 64, 150, text.len()] {
            let mut f = live();
            let (mut seen, mut found, mut asked, mut at) = (Vec::new(), Vec::new(), Vec::new(), 0);
            for piece in text.as_bytes().chunks(size) {
                let r = f.feed(at, piece.to_vec());
                at += piece.len() as u64;
                seen.extend(r.bytes);
                found.extend(r.ready);
                asked.extend(r.prompts);
            }
            seen.extend(f.finish());
            assert_eq!(
                String::from_utf8(seen).unwrap(),
                "one\x1b[31mredtwo\x1b]0;title\x07end",
                "{size}"
            );
            assert_eq!(found, [a.clone(), b.clone()], "{size}");
            assert_eq!(asked.len(), 1, "{size}");
            assert_eq!(
                (asked[0].via, asked[0].target.as_str()),
                (SwitchVia::Su, "ora")
            );
        }
    }

    #[test]
    fn replayed_markers_are_removed_but_never_used() {
        let m = ready(1).to_marker();
        let len = m.len() as u64;
        // Never attached: nothing counts.
        assert_eq!(
            MarkFilter::default().feed(0, m.clone().into_bytes()),
            Filtered::default()
        );
        for (written, used) in [(0, 1), (1, 0), (len - 1, 0), (len, 0)] {
            let mut f = MarkFilter::default();
            f.attached(0, written);
            let r = f.feed(0, m.clone().into_bytes());
            assert!(r.bytes.is_empty());
            assert_eq!(r.ready.len(), used, "{written}");
        }
        let mut f = MarkFilter::default();
        f.attached(0, 1);
        let prompt = password_marker("00ff", SwitchVia::Sudo, "root");
        assert_eq!(f.feed(0, prompt.into_bytes()), Filtered::default());
        // A marker that began before the drop and ends after it.
        let (start, end) = m.as_bytes().split_at(40);
        let mut f = live();
        assert_eq!(f.feed(0, start.to_vec()), Filtered::default());
        f.attached(40, 60);
        assert_eq!(f.feed(40, end.to_vec()).ready.len(), 0);
        // Afterwards new ones count again.
        assert_eq!(f.feed(len, m.clone().into_bytes()).ready.len(), 1);
        // A gap: the start held back does not swallow what follows.
        let mut f = live();
        f.feed(0, start.to_vec());
        f.attached(500, 500);
        assert_eq!(f.feed(500, b"text".to_vec()).bytes, b"text");
    }

    #[test]
    fn what_is_no_marker_reaches_the_terminal() {
        for text in [
            format!("{MARKER}{}{MARKER_END}x", "a".repeat(MAX_BODY + 1)),
            format!("{MARKER}READY;\r\nmore"),
            format!("{MARKER}\u{e4}{MARKER_END}"),
            "\x1b]5379;other\x07".to_owned(),
        ] {
            let mut f = live();
            let r = f.feed(0, text.clone().into_bytes());
            assert_eq!(String::from_utf8(r.bytes).unwrap(), text);
            assert!(r.ready.is_empty());
        }
        // The form of a marker with a wrong content: removed, not used.
        for body in ["READY;/tmp/x;0;00", "READY;", "", "OTHER"] {
            let r = live().feed(0, format!("a{MARKER}{body}{MARKER_END}b").into_bytes());
            assert_eq!(r.bytes, b"ab");
            assert!(r.ready.is_empty());
        }
        // A lone ESC at the end waits, and comes at the end of the output.
        let mut f = live();
        assert_eq!(f.feed(0, b"a\x1b".to_vec()).bytes, b"a");
        assert_eq!(f.finish(), b"\x1b");
        let mut f = live();
        f.feed(0, format!("{MARKER}READY").into_bytes());
        assert!(f.finish().is_empty());
    }
}
