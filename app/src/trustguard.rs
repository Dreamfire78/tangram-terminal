//! The guard of the trust dialogs (host key, RDP certificate): a key that still belonged to the
//! terminal (or to another field) must not answer such a question.
//!
//! Enter and Space only count when the dialog has been visible for [`MIN_VISIBLE`] and no key was
//! pressed for [`QUIET`] before this one; a held key (auto-repeat) never counts. The mouse and Esc are
//! not guarded. The time is passed in, so the tests do not wait.

use std::time::{Duration, Instant};

/// The dialog must have been on screen this long before Enter or Space answers it.
pub(crate) const MIN_VISIBLE: Duration = Duration::from_millis(800);
/// No key may have been pressed for this long before the answering key.
pub(crate) const QUIET: Duration = Duration::from_millis(500);

/// Timing of the key press being handled (see [`KeyClock::press`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct KeyTiming {
    /// The key is a repeat of a held key.
    pub repeat: bool,
    /// Time since the key press before this one (any key, any block); `None`: there was none.
    pub since_prev: Option<Duration>,
}

/// Remembers when the last key was pressed in a window.
#[derive(Debug, Default)]
pub(crate) struct KeyClock {
    last: Option<Instant>,
}

impl KeyClock {
    /// Records a key press at `now` and returns its timing.
    pub fn press(&mut self, now: Instant, repeat: bool) -> KeyTiming {
        let since_prev = self.last.map(|t| now.saturating_duration_since(t));
        self.last = Some(now);
        KeyTiming { repeat, since_prev }
    }
}

/// Per dialog: since when it has been visible.
#[derive(Debug, Default)]
pub(crate) struct TrustGuard {
    shown_at: Option<Instant>,
}

impl TrustGuard {
    /// The dialog is drawn at `now` (only the first call counts).
    pub fn shown(&mut self, now: Instant) {
        self.shown_at.get_or_insert(now);
    }

    /// Whether Enter or Space may answer the question now.
    pub fn allows(&self, now: Instant, key: KeyTiming) -> bool {
        let visible = self
            .shown_at
            .is_some_and(|t| now.saturating_duration_since(t) >= MIN_VISIBLE);
        visible && !key.repeat && key.since_prev.is_none_or(|d| d >= QUIET)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn needs_visible_time_and_quiet() {
        let t0 = Instant::now();
        let mut g = TrustGuard::default();
        let quiet = KeyTiming {
            repeat: false,
            since_prev: Some(ms(2000)),
        };
        // Not drawn yet: nothing counts.
        assert!(!g.allows(t0, quiet));
        g.shown(t0);
        g.shown(t0 + ms(300)); // only the first call counts
        assert!(!g.allows(t0 + ms(799), quiet));
        assert!(g.allows(t0 + ms(800), quiet));
        // A key pressed shortly before.
        let busy = KeyTiming {
            repeat: false,
            since_prev: Some(ms(499)),
        };
        assert!(!g.allows(t0 + ms(5000), busy));
        let calm = KeyTiming {
            repeat: false,
            since_prev: Some(ms(500)),
        };
        assert!(g.allows(t0 + ms(5000), calm));
        // No key before at all.
        assert!(g.allows(t0 + ms(5000), KeyTiming::default()));
        // A held key never counts.
        let held = KeyTiming {
            repeat: true,
            since_prev: Some(ms(30)),
        };
        assert!(!g.allows(t0 + ms(9000), held));
        let held_late = KeyTiming {
            repeat: true,
            since_prev: None,
        };
        assert!(!g.allows(t0 + ms(9000), held_late));
    }

    #[test]
    fn clock_measures_gap_to_previous_key() {
        let t0 = Instant::now();
        let mut c = KeyClock::default();
        assert_eq!(c.press(t0, false).since_prev, None);
        assert_eq!(c.press(t0 + ms(120), false).since_prev, Some(ms(120)));
        let r = c.press(t0 + ms(150), true);
        assert!(r.repeat);
        assert_eq!(r.since_prev, Some(ms(30)));
    }
}
