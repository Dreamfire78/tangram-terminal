//! The terminal cursor after a key press on a software adapter, where every picture is rastered on
//! the CPU and each extra one costs a frame of delay.
//!
//! A key press restarts blinking with the cursor shown. If the cursor was in its dark phase, showing it
//! at once would draw a picture of its own just before the echo of the shell arrives (a few ms later);
//! on a software adapter the echo then waits until that picture is rastered. Instead the cursor stays
//! hidden until the echo moves it, at most [`ECHO_WAIT`] (no echo, e.g. a password prompt), and shows
//! up together with the echo. The blinking itself is unchanged.

use std::time::{Duration, Instant};

/// Longest wait for the echo before the cursor shows anyway.
pub(crate) const ECHO_WAIT: Duration = Duration::from_millis(100);

/// State between a key press and the echo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CursorHold {
    /// The cursor stays hidden until then (or until it moves).
    until: Option<Instant>,
    /// Whether the last painted frame showed the cursor of the focused terminal.
    shown: bool,
}

impl CursorHold {
    /// A key was pressed: hold the cursor back if it is dark now.
    pub(crate) fn key(&mut self, now: Instant) {
        if !self.shown {
            self.until = Some(now + ECHO_WAIT);
        }
    }

    /// The cursor of the focused terminal moved (echo, output): no more holding back.
    pub(crate) fn moved(&mut self) {
        self.until = None;
    }

    /// Whether the cursor shows in this frame, given what blinking says (`on`). Also returns when to
    /// look again while holding back.
    pub(crate) fn paint(&mut self, on: bool, now: Instant) -> (bool, Option<Duration>) {
        let (on, again) = match self.until {
            Some(until) if now < until => (false, Some(until - now)),
            Some(_) => {
                self.until = None;
                (on, None)
            }
            None => (on, None),
        };
        self.shown = on;
        (on, again)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_key_in_the_dark_phase_keeps_the_cursor_hidden_until_the_echo() {
        let t = Instant::now();
        let mut h = CursorHold::default();
        assert_eq!(h.paint(false, t), (false, None));
        h.key(t + ms(10));
        // The frame of the key itself: blinking says "on", the cursor stays dark.
        assert_eq!(h.paint(true, t + ms(11)), (false, Some(ms(99))));
        // The echo moved the cursor: shown in the frame of the echo.
        h.moved();
        assert_eq!(h.paint(true, t + ms(14)), (true, None));
    }

    #[test]
    fn without_an_echo_the_cursor_shows_after_the_wait() {
        let t = Instant::now();
        let mut h = CursorHold::default();
        h.paint(false, t);
        h.key(t);
        assert_eq!(h.paint(true, t + ms(50)), (false, Some(ms(50))));
        assert_eq!(h.paint(true, t + ECHO_WAIT), (true, None));
        // And afterwards blinking is in charge again.
        assert_eq!(h.paint(false, t + ms(700)), (false, None));
    }

    #[test]
    fn a_key_while_the_cursor_shows_changes_nothing() {
        let t = Instant::now();
        let mut h = CursorHold::default();
        assert_eq!(h.paint(true, t), (true, None));
        h.key(t + ms(5));
        assert_eq!(h.paint(true, t + ms(6)), (true, None));
    }

    #[test]
    fn typing_on_keeps_the_hold_until_the_first_echo_only() {
        let t = Instant::now();
        let mut h = CursorHold::default();
        h.paint(false, t);
        h.key(t);
        assert!(!h.paint(true, t + ms(1)).0);
        // A second key before the echo: the cursor is still dark, the wait starts again.
        h.key(t + ms(30));
        assert_eq!(h.paint(true, t + ms(31)), (false, Some(ms(99))));
        h.moved();
        assert!(h.paint(true, t + ms(40)).0);
        // Shown now: the next key does not hide it.
        h.key(t + ms(60));
        assert!(h.paint(true, t + ms(61)).0);
    }
}
