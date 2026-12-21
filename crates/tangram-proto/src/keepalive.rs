//! Keepalive of a helper connection: notice a silently dropped connection on both ends.
//!
//! * The client sends a `PING` every [`KeepaliveOptions::interval`] and announces this in `HELLO`
//!   ([`crate::msg::HelloKeepalive`]) together with the silence after which the helper may end
//!   ([`KeepaliveOptions::helper_idle`]). A helper that understood it says so with the capability `keepalive`.
//! * Both sides count **any incoming byte** as a sign of life, not the answer to a particular `PING`: a large
//!   transfer or a slow link delays answers, but bytes keep coming as long as the connection lives.
//! * The client closes the connection when nothing arrived for [`KeepaliveOptions::dead_after`]; every waiting call
//!   then fails with `Disconnected` and the owner starts a new helper when it is needed again.
//! * A long pause of the watching thread itself (the machine slept, the process was stopped) never counts as
//!   silence of the peer: the watch starts again from the moment the thread runs again.

use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How often the client sends at least a `PING`. Small next to every limit below; one tiny frame per interval.
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Silence after which the client gives a helper connection up. Equal to the SSH layer's own keepalive budget
/// (`ServerAliveInterval` 30 s × (`ServerAliveCountMax` 3 + 1), `tangram-ssh`), so a helper connection never ends
/// before the SSH connection under it would be given up on a link that TCP may still recover (mobile dead spots).
pub const KEEPALIVE_DEAD_AFTER: Duration = Duration::from_secs(120);

/// Silence after which the helper ends (announced in `HELLO`). Longer than [`KEEPALIVE_DEAD_AFTER`], so while the
/// program runs the helper does not end before the program gives the connection up itself; a helper whose program
/// vanished silently is gone after three minutes instead of when sshd finally drops the connection (possibly
/// hours). A program that sleeps longer than this sends nothing meanwhile: its helpers end even if TCP survives the
/// sleep, and after waking the program starts them again (durable blocks show a short "disconnected").
pub const KEEPALIVE_HELPER_IDLE: Duration = Duration::from_secs(180);

/// Keepalive settings of a client connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepaliveOptions {
    /// How often a `PING` is sent.
    pub interval: Duration,
    /// Silence (no byte from the helper) after which the client closes the connection.
    pub dead_after: Duration,
    /// Silence after which the helper may end; sent in `HELLO`.
    pub helper_idle: Duration,
}

impl Default for KeepaliveOptions {
    fn default() -> Self {
        Self {
            interval: KEEPALIVE_INTERVAL,
            dead_after: KEEPALIVE_DEAD_AFTER,
            helper_idle: KEEPALIVE_HELPER_IDLE,
        }
    }
}

/// When the last byte arrived. Shared between the reading side and the watch.
#[derive(Debug)]
pub struct Activity {
    base: Instant,
    /// Milliseconds after `base`.
    last: AtomicU64,
}

impl Activity {
    /// A counter that has seen nothing yet.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            last: AtomicU64::new(0),
        })
    }

    /// Something arrived now.
    pub fn touch(&self) {
        let ms = u64::try_from(self.base.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last.fetch_max(ms, Ordering::AcqRel);
    }

    /// When something arrived last (the start if nothing did).
    pub fn last(&self) -> Instant {
        self.base + Duration::from_millis(self.last.load(Ordering::Acquire))
    }
}

/// A reader that records every successful read in an [`Activity`].
pub struct Counting<R> {
    inner: R,
    activity: Arc<Activity>,
}

impl<R> Counting<R> {
    /// Wraps `inner`; every read that returns bytes counts as activity in `activity`.
    pub fn new(inner: R, activity: Arc<Activity>) -> Self {
        Self { inner, activity }
    }
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.activity.touch();
        }
        Ok(n)
    }
}

/// The decision of one look at the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Alive as far as known: send the next `PING`.
    Ping,
    /// Nothing arrived for this long (at least the limit): give up.
    Dead(Duration),
}

/// Decides from the times of the looks and of the last incoming byte. Pure logic, tested below.
#[derive(Debug)]
pub struct Watch {
    /// Expected time between two looks.
    period: Duration,
    limit: Duration,
    last_look: Instant,
    /// Silence only counts from here (start, or the end of a pause of the watch itself).
    from: Instant,
}

impl Watch {
    /// A watch that looks every `period` and gives up after `limit` of silence; `now` is the start.
    pub fn new(period: Duration, limit: Duration, now: Instant) -> Self {
        Self {
            period,
            limit,
            last_look: now,
            from: now,
        }
    }

    /// A look at `now`; `last_rx` is when the last byte arrived.
    pub fn look(&mut self, now: Instant, last_rx: Instant) -> Verdict {
        let gap = now.saturating_duration_since(self.last_look);
        self.last_look = now;
        // The watch itself did not run for a while (sleep, stopped process, heavy load): what the peer did in that
        // time is unknown, so the silence starts now; the next `PING` asks again.
        if gap
            > self
                .period
                .saturating_mul(2)
                .max(self.period + Duration::from_secs(1))
        {
            self.from = now;
        }
        let quiet = now.saturating_duration_since(last_rx.max(self.from));
        if quiet >= self.limit {
            Verdict::Dead(quiet)
        } else {
            Verdict::Ping
        }
    }
}

/// Silence after which a helper ends, from the client's announcement: never shorter than two `PING`s and never
/// below one second, whatever a client says.
pub fn helper_limit(interval: Duration, idle_limit: Duration) -> Duration {
    idle_limit
        .max(interval.saturating_mul(2))
        .max(Duration::from_secs(1))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn traffic_keeps_it_alive_and_silence_ends_it() {
        let t0 = Instant::now();
        let mut w = Watch::new(15 * S, 120 * S, t0);
        // Bytes every look: alive forever.
        for i in 1..20u32 {
            let now = t0 + 15 * S * i;
            assert_eq!(w.look(now, now - S), Verdict::Ping);
        }
        // Then silence: dead once 120 s passed since the last byte, not before.
        let last = t0 + 15 * S * 19 - S;
        let mut verdicts = Vec::new();
        for i in 20..30u32 {
            verdicts.push((i, w.look(t0 + 15 * S * i, last)));
        }
        let first_dead = verdicts
            .iter()
            .find(|(_, v)| matches!(v, Verdict::Dead(_)))
            .map(|(i, _)| *i)
            .unwrap();
        // last = 284 s; 120 s later = 404 s; looks are at 15 s steps: 405 s = look 27.
        assert_eq!(first_dead, 27);
        assert!(matches!(verdicts[7].1, Verdict::Dead(d) if d >= 120 * S));
    }

    #[test]
    fn silence_from_the_start_counts() {
        let t0 = Instant::now();
        let mut w = Watch::new(S, 3 * S, t0);
        assert_eq!(w.look(t0 + S, t0), Verdict::Ping);
        assert_eq!(w.look(t0 + 2 * S, t0), Verdict::Ping);
        assert!(matches!(w.look(t0 + 3 * S, t0), Verdict::Dead(_)));
    }

    #[test]
    fn a_pause_of_the_watch_is_not_silence_of_the_peer() {
        let t0 = Instant::now();
        let mut w = Watch::new(15 * S, 120 * S, t0);
        assert_eq!(w.look(t0 + 15 * S, t0 + 14 * S), Verdict::Ping);
        // The machine slept for an hour: the first look after it asks again instead of giving up.
        let woke = t0 + 3600 * S;
        assert_eq!(w.look(woke, t0 + 14 * S), Verdict::Ping);
        // Still nothing afterwards: dead 120 s after waking.
        let mut now = woke;
        let mut dead = None;
        for _ in 0..10 {
            now += 15 * S;
            if let Verdict::Dead(d) = w.look(now, t0 + 14 * S) {
                dead = Some((now - woke, d));
                break;
            }
        }
        let (after, quiet) = dead.unwrap();
        assert_eq!(after, 120 * S);
        assert_eq!(quiet, 120 * S);
    }

    #[test]
    fn counting_reader_records_reads() {
        let a = Activity::new();
        let before = a.last();
        std::thread::sleep(Duration::from_millis(20));
        let mut r = Counting::new(&b"abc"[..], Arc::clone(&a));
        let mut buf = [0u8; 2];
        assert_eq!(r.read(&mut buf).unwrap(), 2);
        assert!(a.last() > before);
        // End of input is no sign of life.
        let mut empty = Counting::new(&b""[..], Arc::clone(&a));
        let seen = a.last();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(empty.read(&mut buf).unwrap(), 0);
        assert_eq!(a.last(), seen);
    }

    #[test]
    fn helper_limit_has_a_floor() {
        assert_eq!(helper_limit(15 * S, 180 * S), 180 * S);
        assert_eq!(helper_limit(15 * S, 10 * S), 30 * S);
        assert_eq!(
            helper_limit(Duration::from_millis(100), Duration::from_millis(100)),
            S
        );
    }
}
