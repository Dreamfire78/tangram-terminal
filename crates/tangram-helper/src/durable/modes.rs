//! Mode track of a durable session ("Wiederherstellen"): follows the bytes that fall out of the output
//! ring and remembers the terminal modes in effect at the ring's start. After a restart of the program the ring is
//! replayed into an empty emulator; [`ModeTrack::sequence`] is played first, so a session that switched to the
//! alternate screen (or turned mouse reporting on) long ago is shown in that state.
//!
//! Tracked DEC private modes: 1 (cursor keys), 25 (cursor visible), 47/1047/1049 (alternate screen),
//! 1000/1002/1003/1006 (mouse) and 2004 (bracketed paste). `ESC c` (full reset) and `CSI ! p` (soft reset) go back
//! to the defaults. A small state machine, no allocation per byte.

/// Modes and their state after a reset.
const TRACKED: [(u16, bool); 8] = [
    (1, false),
    (25, true),
    (1000, false),
    (1002, false),
    (1003, false),
    (1006, false),
    (2004, false),
    // The alternate screen is kept apart (three modes switch it).
    (0, false),
];
/// Parameters kept per CSI sequence; more are ignored.
const MAX_PARAMS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parse {
    Ground,
    Esc,
    Csi,
}

/// Terminal modes at the start of the ring.
#[derive(Debug, Clone)]
pub struct ModeTrack {
    on: [bool; TRACKED.len()],
    /// Mode that switched to the alternate screen (47, 1047, 1049), 0 = main screen.
    alt: u16,
    state: Parse,
    private: bool,
    /// Intermediate bytes or other parameter characters: not a plain DEC mode sequence.
    odd: bool,
    bang: bool,
    params: [u16; MAX_PARAMS],
    count: usize,
    cur: Option<u16>,
}

impl Default for ModeTrack {
    fn default() -> Self {
        Self::new()
    }
}

impl ModeTrack {
    /// A tracker with the default state of every tracked mode.
    pub fn new() -> Self {
        Self {
            on: TRACKED.map(|(_, d)| d),
            alt: 0,
            state: Parse::Ground,
            private: false,
            odd: false,
            bang: false,
            params: [0; MAX_PARAMS],
            count: 0,
            cur: None,
        }
    }

    fn reset_modes(&mut self) {
        self.on = TRACKED.map(|(_, d)| d);
        self.alt = 0;
    }

    /// Follows `bytes` (in stream order, across calls).
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        match self.state {
            Parse::Ground => {
                if b == 0x1b {
                    self.state = Parse::Esc;
                }
            }
            Parse::Esc => match b {
                b'[' => {
                    self.state = Parse::Csi;
                    self.private = false;
                    self.odd = false;
                    self.bang = false;
                    self.count = 0;
                    self.cur = None;
                }
                b'c' => {
                    self.reset_modes();
                    self.state = Parse::Ground;
                }
                0x1b => {}
                _ => self.state = Parse::Ground,
            },
            Parse::Csi => match b {
                b'0'..=b'9' => {
                    let d = u16::from(b - b'0');
                    self.cur = Some(self.cur.unwrap_or(0).saturating_mul(10).saturating_add(d));
                }
                b';' => self.push_param(),
                b'?' if self.count == 0 && self.cur.is_none() && !self.private => {
                    self.private = true;
                }
                b'!' => self.bang = true,
                // Other parameter or intermediate bytes.
                0x20..=0x2f | 0x3a..=0x3f => self.odd = true,
                0x40..=0x7e => {
                    self.push_param();
                    self.finish(b);
                    self.state = Parse::Ground;
                }
                // ESC starts a new sequence; CAN and SUB abort.
                0x1b => self.state = Parse::Esc,
                0x18 | 0x1a => self.state = Parse::Ground,
                // C0 controls are executed inside a sequence without ending it.
                _ => {}
            },
        }
    }

    fn push_param(&mut self) {
        if self.count < MAX_PARAMS {
            self.params[self.count] = self.cur.unwrap_or(0);
            self.count += 1;
        }
        self.cur = None;
    }

    fn finish(&mut self, final_byte: u8) {
        if self.bang && !self.private && final_byte == b'p' {
            // DECSTR (soft reset): cursor visible, cursor keys normal; the screen stays.
            self.set(25, true);
            self.set(1, false);
            return;
        }
        if !self.private || self.odd || self.bang {
            return;
        }
        let on = match final_byte {
            b'h' => true,
            b'l' => false,
            _ => return,
        };
        for i in 0..self.count {
            let mode = self.params[i];
            match mode {
                47 | 1047 | 1049 => self.alt = if on { mode } else { 0 },
                m => self.set(m, on),
            }
        }
    }

    fn set(&mut self, mode: u16, on: bool) {
        if let Some(i) = TRACKED.iter().position(|(m, _)| *m == mode && mode != 0) {
            self.on[i] = on;
        }
    }

    /// Escape sequences that put a terminal in its default state into the tracked state (empty if nothing
    /// differs). The alternate screen comes first, so later modes apply to it.
    pub fn sequence(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if self.alt != 0 {
            out.extend_from_slice(format!("\x1b[?{}h", self.alt).as_bytes());
        }
        for (i, (mode, default)) in TRACKED.iter().enumerate() {
            if *mode != 0 && self.on[i] != *default {
                let c = if self.on[i] { 'h' } else { 'l' };
                out.extend_from_slice(format!("\x1b[?{mode}{c}").as_bytes());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(input: &[u8]) -> String {
        let mut t = ModeTrack::new();
        t.feed(input);
        String::from_utf8_lossy(&t.sequence()).into_owned()
    }

    #[test]
    fn defaults_give_nothing() {
        assert_eq!(seq(b""), "");
        assert_eq!(seq(b"plain text\r\n\x1b[1;31mred\x1b[0m"), "");
    }

    #[test]
    fn alternate_screen_and_modes() {
        assert_eq!(
            seq(b"\x1b[?1049h\x1b[?1h\x1b[?25l"),
            "\x1b[?1049h\x1b[?1h\x1b[?25l"
        );
        // Several modes in one sequence, then some reset again.
        assert_eq!(
            seq(b"\x1b[?1000;1006;2004h\x1b[?1000l"),
            "\x1b[?1006h\x1b[?2004h"
        );
        // Leaving the alternate screen.
        assert_eq!(seq(b"\x1b[?1049hvim\x1b[?1049l"), "");
        assert_eq!(seq(b"\x1b[?47h"), "\x1b[?47h");
    }

    #[test]
    fn sequences_split_across_chunks() {
        let mut t = ModeTrack::new();
        for b in b"x\x1b[?10" {
            t.feed(&[*b]);
        }
        t.feed(b"49");
        t.feed(b"h");
        assert_eq!(t.sequence(), b"\x1b[?1049h");
    }

    #[test]
    fn resets_and_foreign_sequences() {
        assert_eq!(seq(b"\x1b[?1049h\x1b[?25l\x1bc"), "");
        assert_eq!(seq(b"\x1b[?25l\x1b[?1h\x1b[!p"), "");
        // Not DEC private, with intermediates, or aborted: ignored.
        assert_eq!(seq(b"\x1b[4h\x1b[?1 h\x1b[?10\x1849h"), "");
        // ESC inside a sequence starts a new one.
        assert_eq!(seq(b"\x1b[?1\x1b[?2004h"), "\x1b[?2004h");
        // A huge number saturates instead of overflowing.
        assert_eq!(seq(b"\x1b[?99999999999h"), "");
    }
}
