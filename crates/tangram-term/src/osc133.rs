//! OSC 133 (shell integration / semantic prompt marks) detection.
//!
//! `alacritty_terminal` ignores OSC 133, so the parser thread runs the raw output through an
//! [`Osc133Scanner`] as well. A shell with the integration announces its phases with
//! `ESC ] 133 ; <mark> [; params] BEL` (or `ST` = `ESC \`):
//!
//! | mark | meaning |
//! |---|---|
//! | `A` | prompt starts |
//! | `B` | prompt ends, the user's input starts |
//! | `C` | the entered command starts running |
//! | `D[;exit]` | the command finished |
//!
//! The marks only feed a [`PromptState`]; nothing else is ever triggered by them. The program
//! output (and a remote peer) can forge them, which can at most make the "does a program still
//! run?" question wrong.

/// Longest payload we keep (`133;D;<exit>` plus parameters); longer ones are ignored.
const MAX_PAYLOAD: usize = 64;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// One OSC 133 mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptMark {
    /// `A`: the prompt starts.
    PromptStart,
    /// `B`: the prompt ended, input starts.
    InputStart,
    /// `C`: the command starts running.
    CommandStart,
    /// `D[;exit]`: the command finished, with its exit code if announced.
    CommandEnd(Option<i32>),
}

/// What the shell's marks say about the terminal. The state of a terminal whose shell sends no
/// marks stays [`PromptState::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptState {
    /// No mark seen (the shell has no integration, or has not shown a prompt yet).
    #[default]
    Unknown,
    /// The shell waits for input (after `A`, `B` or `D`).
    Idle,
    /// A command runs (after `C`).
    Running,
}

impl PromptState {
    /// The state after `mark`. `Idle` is only claimed once a `C` was seen: a shell that sends
    /// prompt marks but never `C` (no way to hook the command start) cannot tell us that
    /// nothing runs, so it stays `Unknown` and the caller uses its other detection.
    #[must_use]
    pub fn after(self, mark: PromptMark) -> Self {
        match (self, mark) {
            (_, PromptMark::CommandStart) => Self::Running,
            (Self::Unknown, _) => Self::Unknown,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    Collect,
    Skip,
    OscEscape { skipping: bool },
}

/// Incremental scanner for OSC 133 sequences. Keeps its state across chunks, so a sequence may
/// be split anywhere.
#[derive(Debug)]
pub(crate) struct Osc133Scanner {
    state: State,
    payload: Vec<u8>,
}

impl Default for Osc133Scanner {
    fn default() -> Self {
        Self {
            state: State::Ground,
            payload: Vec::new(),
        }
    }
}

impl Osc133Scanner {
    /// Scans `bytes` and returns the marks completed in it, in order.
    pub(crate) fn scan(&mut self, bytes: &[u8]) -> Vec<PromptMark> {
        let mut found = Vec::new();
        for &b in bytes {
            if let Some(mark) = self.step(b) {
                found.push(mark);
            }
        }
        found
    }

    fn step(&mut self, b: u8) -> Option<PromptMark> {
        match self.state {
            State::Ground => {
                if b == ESC {
                    self.state = State::Escape;
                }
            }
            State::Escape => {
                self.state = match b {
                    b']' => {
                        self.payload.clear();
                        State::Collect
                    }
                    ESC => State::Escape,
                    _ => State::Ground,
                };
            }
            State::Collect | State::Skip => {
                let skipping = self.state == State::Skip;
                match b {
                    BEL => {
                        self.state = State::Ground;
                        return if skipping { None } else { self.finish() };
                    }
                    ESC => self.state = State::OscEscape { skipping },
                    CAN | SUB => self.state = State::Ground,
                    _ if skipping => {}
                    _ => {
                        self.payload.push(b);
                        // Only "133;" is collected; give up early on anything else.
                        let n = self.payload.len();
                        let wanted = n > 4 || b"133;"[n - 1] == b;
                        if !wanted || n > MAX_PAYLOAD {
                            self.payload.clear();
                            self.state = State::Skip;
                        }
                    }
                }
            }
            State::OscEscape { skipping } => {
                if b == b'\\' {
                    self.state = State::Ground;
                    return if skipping { None } else { self.finish() };
                }
                // Any other byte aborts the OSC; the ESC may start a new sequence.
                self.payload.clear();
                self.state = State::Escape;
                return self.step(b);
            }
        }
        None
    }

    fn finish(&mut self) -> Option<PromptMark> {
        let payload = std::mem::take(&mut self.payload);
        parse_mark(payload.strip_prefix(b"133;")?)
    }
}

/// Parses the part after `133;` (`A`, `B;aid=1`, `C`, `D;0`). Unknown marks give `None`.
fn parse_mark(rest: &[u8]) -> Option<PromptMark> {
    let (&kind, params) = rest.split_first()?;
    // After the letter only the end of the payload or a `;` parameter list may follow.
    if !params.is_empty() && params[0] != b';' {
        return None;
    }
    match kind {
        b'A' => Some(PromptMark::PromptStart),
        b'B' => Some(PromptMark::InputStart),
        b'C' => Some(PromptMark::CommandStart),
        b'D' => {
            let code = params
                .strip_prefix(b";")
                .and_then(|p| p.split(|&c| c == b';').next())
                .and_then(|p| std::str::from_utf8(p).ok())
                .and_then(|p| p.parse::<i32>().ok());
            Some(PromptMark::CommandEnd(code))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PromptMark::*;

    fn scan(s: &[u8]) -> Vec<PromptMark> {
        Osc133Scanner::default().scan(s)
    }

    #[test]
    fn parses_all_marks_with_both_terminators() {
        assert_eq!(scan(b"\x1b]133;A\x07"), [PromptStart]);
        assert_eq!(scan(b"\x1b]133;B\x1b\\"), [InputStart]);
        assert_eq!(scan(b"\x1b]133;C\x07"), [CommandStart]);
        assert_eq!(scan(b"\x1b]133;D\x07"), [CommandEnd(None)]);
        assert_eq!(scan(b"\x1b]133;D;0\x07"), [CommandEnd(Some(0))]);
        assert_eq!(scan(b"\x1b]133;D;-1\x1b\\"), [CommandEnd(Some(-1))]);
        assert_eq!(scan(b"\x1b]133;D;130;extra\x07"), [CommandEnd(Some(130))]);
        assert_eq!(scan(b"\x1b]133;A;aid=7;cl=m\x07"), [PromptStart]);
    }

    #[test]
    fn several_marks_come_in_order_amid_other_output() {
        let got = scan(
            b"x\x1b]133;D;1\x07\x1b]7;file:///c\x07\x1b]133;A\x07PS> \x1b]133;B\x07ls\r\n\x1b]133;C\x07",
        );
        assert_eq!(
            got,
            [CommandEnd(Some(1)), PromptStart, InputStart, CommandStart]
        );
    }

    #[test]
    fn broken_and_unknown_sequences_are_ignored() {
        for s in [
            &b"\x1b]133;\x07"[..],
            b"\x1b]133\x07",
            b"\x1b]133;X\x07",
            b"\x1b]133;AB\x07",
            b"\x1b]1333;A\x07",
            b"\x1b]13;A\x07",
            b"\x1b]7;file:///x\x07",
            b"\x1b]0;title\x07",
            b"\x1b]133;A",
            b"\x1b]133;A\x18",
            b"\x1b]133;A\x1a\x07",
            b"\x1b[133;A\x07",
            b"133;A\x07",
        ] {
            assert!(scan(s).is_empty(), "{s:?}");
        }
        // Garbage exit code: the end mark still counts.
        assert_eq!(scan(b"\x1b]133;D;zz\x07"), [CommandEnd(None)]);
        // Overlong payload is dropped, scanning continues afterwards.
        let mut long = b"\x1b]133;A;".to_vec();
        long.extend(std::iter::repeat_n(b'x', 200));
        long.extend_from_slice(b"\x07\x1b]133;C\x07");
        assert_eq!(scan(&long), [CommandStart]);
        // An aborted OSC does not swallow the following one.
        assert_eq!(scan(b"\x1b]133;A\x1b\x1b]133;C\x07"), [CommandStart]);
    }

    #[test]
    fn sequences_may_be_split_anywhere() {
        let whole = b"ab\x1b]133;D;5\x1b\\cd\x1b]133;A\x07";
        for cut in 0..whole.len() {
            let mut s = Osc133Scanner::default();
            let mut got = s.scan(&whole[..cut]);
            got.extend(s.scan(&whole[cut..]));
            assert_eq!(got, [CommandEnd(Some(5)), PromptStart], "cut at {cut}");
        }
    }

    #[test]
    fn state_follows_the_marks() {
        let s = PromptState::default();
        assert_eq!(s, PromptState::Unknown);
        // Prompt marks alone claim nothing: no `C` seen yet.
        for m in [PromptStart, InputStart, CommandEnd(Some(0))] {
            assert_eq!(s.after(m), PromptState::Unknown);
        }
        let s = s.after(CommandStart);
        assert_eq!(s, PromptState::Running);
        assert_eq!(s.after(CommandEnd(Some(0))), PromptState::Idle);
        assert_eq!(s.after(PromptStart), PromptState::Idle);
        let idle = s.after(CommandEnd(None));
        assert_eq!(idle.after(PromptStart), PromptState::Idle);
        assert_eq!(idle.after(InputStart), PromptState::Idle);
        assert_eq!(idle.after(CommandStart), PromptState::Running);
    }
}
