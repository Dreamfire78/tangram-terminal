//! Local time without a C library or a time zone crate: the offset from UTC of the machine's time zone, read from
//! the TZif file (`/etc/localtime`, or the zone named by `TZ`) including its POSIX rule for the years after the
//! last explicit transition (RFC 8536, POSIX.1 `TZ`). Windows asks the system instead; this module is used on Unix
//! (the parser itself compiles everywhere so that its tests run on every platform).
//!
//! The zone is read once per process; a change of the system time zone applies after a restart.

#![cfg_attr(windows, allow(dead_code))]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A parsed time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    /// UTC instants (seconds) at which the zone switches to `types[index]`, ascending.
    transitions: Vec<(i64, usize)>,
    /// `(offset from UTC in seconds, is daylight saving time)`.
    types: Vec<(i32, bool)>,
    /// Rule for instants after the last transition.
    rule: Option<PosixRule>,
}

impl Zone {
    /// A zone without daylight saving time.
    pub fn fixed(offset: i32) -> Self {
        Self {
            transitions: Vec::new(),
            types: vec![(offset, false)],
            rule: None,
        }
    }

    /// Parses the contents of a TZif file (version 1 to 4).
    pub fn from_tzif(data: &[u8]) -> Option<Self> {
        let first = Header::parse(data)?;
        let (header, body, v2) = if first.version >= b'2' {
            let skip = 44 + first.v1_body_len();
            let second = Header::parse(data.get(skip..)?)?;
            (second, data.get(skip + 44..)?, true)
        } else {
            (first, data.get(44..)?, false)
        };
        let time_len = if v2 { 8 } else { 4 };
        let mut at = 0usize;
        let mut take = |n: usize| -> Option<&[u8]> {
            let s = body.get(at..at.checked_add(n)?)?;
            at += n;
            Some(s)
        };
        let times = take(header.timecnt * time_len)?;
        let indexes = take(header.timecnt)?;
        let ttinfo = take(header.typecnt * 6)?;
        let _abbrev = take(header.charcnt)?;
        let _leap = take(header.leapcnt * (time_len + 4))?;
        let _std = take(header.isstdcnt)?;
        let _ut = take(header.isutcnt)?;
        let footer = &body[at..];

        let types: Vec<(i32, bool)> = ttinfo
            .as_chunks::<6>()
            .0
            .iter()
            .map(|c| (i32::from_be_bytes([c[0], c[1], c[2], c[3]]), c[4] != 0))
            .collect();
        if types.is_empty() {
            return None;
        }
        let mut transitions = Vec::with_capacity(header.timecnt);
        for (i, &idx) in indexes.iter().enumerate() {
            let raw = &times[i * time_len..(i + 1) * time_len];
            let t = if v2 {
                i64::from_be_bytes(raw.try_into().ok()?)
            } else {
                i64::from(i32::from_be_bytes(raw.try_into().ok()?))
            };
            let idx = usize::from(idx);
            if idx >= types.len() {
                return None;
            }
            transitions.push((t, idx));
        }
        let rule = (v2 && footer.first() == Some(&b'\n'))
            .then(|| {
                let end = footer[1..].iter().position(|&b| b == b'\n')?;
                std::str::from_utf8(&footer[1..1 + end]).ok()
            })
            .flatten()
            .filter(|s| !s.is_empty())
            .and_then(PosixRule::parse);
        Some(Self {
            transitions,
            types,
            rule,
        })
    }

    /// A zone from a POSIX `TZ` string such as `CET-1CEST,M3.5.0,M10.5.0/3`.
    pub fn from_posix(spec: &str) -> Option<Self> {
        let rule = PosixRule::parse(spec)?;
        Some(Self {
            transitions: Vec::new(),
            types: vec![(rule.std_offset, false)],
            rule: Some(rule),
        })
    }

    /// Seconds to add to a UTC instant to get the local wall clock time.
    pub fn offset_at(&self, utc: i64) -> i32 {
        match self.transitions.last() {
            None => match &self.rule {
                Some(rule) => rule.offset_at(utc),
                None => self.types.first().map_or(0, |t| t.0),
            },
            Some(&(last, idx)) => {
                if utc >= last {
                    return match &self.rule {
                        Some(rule) => rule.offset_at(utc),
                        None => self.types[idx].0,
                    };
                }
                match self.transitions.partition_point(|&(t, _)| t <= utc) {
                    // Before the first transition: the first standard time type (RFC 8536 section 3.2).
                    0 => self
                        .types
                        .iter()
                        .find(|t| !t.1)
                        .or(self.types.first())
                        .map_or(0, |t| t.0),
                    n => self.types[self.transitions[n - 1].1].0,
                }
            }
        }
    }
}

struct Header {
    version: u8,
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

impl Header {
    fn parse(data: &[u8]) -> Option<Self> {
        if data.get(..4)? != b"TZif" {
            return None;
        }
        let version = *data.get(4)?;
        let count = |i: usize| -> Option<usize> {
            let b = data.get(20 + i * 4..24 + i * 4)?;
            usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok()
        };
        Some(Self {
            version,
            isutcnt: count(0)?,
            isstdcnt: count(1)?,
            leapcnt: count(2)?,
            timecnt: count(3)?,
            typecnt: count(4)?,
            charcnt: count(5)?,
        })
    }

    /// Size of the data block of a version 1 section (32-bit times).
    fn v1_body_len(&self) -> usize {
        self.timecnt * 5
            + self.typecnt * 6
            + self.charcnt
            + self.leapcnt * 8
            + self.isstdcnt
            + self.isutcnt
    }
}

/// When a daylight saving period starts or ends within a year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Day {
    /// `Mm.w.d`: weekday `d` (0 = Sunday) of week `w` (5 = last) of month `m`.
    NthWeekday { month: u32, week: u32, weekday: u32 },
    /// `Jn`: day 1 to 365, February 29 is never counted.
    Julian1(u32),
    /// `n`: day 0 to 365, February 29 is counted.
    Julian0(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Change {
    day: Day,
    /// Seconds after local midnight (may be negative or more than a day).
    time: i32,
}

/// The rule of a POSIX `TZ` string.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PosixRule {
    std_offset: i32,
    /// Daylight saving time: its offset and the start and end of the period.
    dst: Option<(i32, Change, Change)>,
}

impl PosixRule {
    fn parse(s: &str) -> Option<Self> {
        let mut p = Parser {
            s: s.as_bytes(),
            at: 0,
        };
        p.name()?;
        let std_offset = -p.offset()?;
        if p.at >= p.s.len() {
            return Some(Self {
                std_offset,
                dst: None,
            });
        }
        p.name()?;
        let dst_offset = match p.peek() {
            Some(b',') | None => std_offset + 3600,
            _ => -p.offset()?,
        };
        let (start, end) = if p.peek() == Some(b',') {
            p.at += 1;
            let start = p.change()?;
            if p.peek() != Some(b',') {
                return None;
            }
            p.at += 1;
            (start, p.change()?)
        } else {
            // No rule given: the rule of the United States.
            let day = |month, week| Change {
                day: Day::NthWeekday {
                    month,
                    week,
                    weekday: 0,
                },
                time: 7200,
            };
            (day(3, 2), day(11, 1))
        };
        (p.at == p.s.len()).then_some(Self {
            std_offset,
            dst: Some((dst_offset, start, end)),
        })
    }

    fn offset_at(&self, utc: i64) -> i32 {
        let Some((dst_offset, start, end)) = self.dst else {
            return self.std_offset;
        };
        let year = civil_year(utc + i64::from(self.std_offset));
        // The start is given in standard time, the end in daylight saving time.
        let start_utc = change_instant(year, start) - i64::from(self.std_offset);
        let end_utc = change_instant(year, end) - i64::from(dst_offset);
        let in_dst = if start_utc < end_utc {
            utc >= start_utc && utc < end_utc
        } else {
            // Southern hemisphere: the period spans the new year.
            !(utc >= end_utc && utc < start_utc)
        };
        if in_dst { dst_offset } else { self.std_offset }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }

    /// A zone name: letters, or anything in angle brackets.
    fn name(&mut self) -> Option<()> {
        if self.peek() == Some(b'<') {
            let end = self.s[self.at..].iter().position(|&b| b == b'>')?;
            self.at += end + 1;
            return Some(());
        }
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
            self.at += 1;
        }
        (self.at - start >= 3).then_some(())
    }

    fn number(&mut self) -> Option<i32> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        std::str::from_utf8(&self.s[start..self.at])
            .ok()?
            .parse()
            .ok()
    }

    /// `[+-]hh[:mm[:ss]]` in seconds.
    fn offset(&mut self) -> Option<i32> {
        let sign = match self.peek() {
            Some(b'-') => {
                self.at += 1;
                -1
            }
            Some(b'+') => {
                self.at += 1;
                1
            }
            _ => 1,
        };
        let mut secs = self.number()? * 3600;
        for unit in [60, 1] {
            if self.peek() != Some(b':') {
                break;
            }
            self.at += 1;
            secs += self.number()? * unit;
        }
        Some(sign * secs)
    }

    fn change(&mut self) -> Option<Change> {
        let day = match self.peek()? {
            b'M' => {
                self.at += 1;
                let month = u32::try_from(self.number()?).ok()?;
                if self.peek() != Some(b'.') {
                    return None;
                }
                self.at += 1;
                let week = u32::try_from(self.number()?).ok()?;
                if self.peek() != Some(b'.') {
                    return None;
                }
                self.at += 1;
                let weekday = u32::try_from(self.number()?).ok()?;
                if !(1..=12).contains(&month) || !(1..=5).contains(&week) || weekday > 6 {
                    return None;
                }
                Day::NthWeekday {
                    month,
                    week,
                    weekday,
                }
            }
            b'J' => {
                self.at += 1;
                Day::Julian1(u32::try_from(self.number()?).ok()?)
            }
            _ => Day::Julian0(u32::try_from(self.number()?).ok()?),
        };
        let time = if self.peek() == Some(b'/') {
            self.at += 1;
            self.offset()?
        } else {
            7200
        };
        Some(Change { day, time })
    }
}

/// Days since 1970-01-01 of a civil date (H. Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil year of a (local) Unix time.
fn civil_year(secs: i64) -> i64 {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mp = (5 * (doe - (365 * yoe + yoe / 4 - yoe / 100)) + 2) / 153;
    yoe + era * 400 + i64::from(mp >= 10)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Seconds since 1970-01-01 00:00 (as if UTC) of a rule's change in `year`.
fn change_instant(year: i64, c: Change) -> i64 {
    let day = match c.day {
        Day::NthWeekday {
            month,
            week,
            weekday,
        } => {
            let first = days_from_civil(year, month, 1);
            // 1970-01-01 was a Thursday (4).
            let first_weekday = (first + 4).rem_euclid(7);
            let delta = (i64::from(weekday) - first_weekday).rem_euclid(7);
            let mut d = 1 + delta + i64::from(week - 1) * 7;
            if d > i64::from(days_in_month(year, month)) {
                d -= 7;
            }
            first + d - 1
        }
        Day::Julian1(n) => {
            let n = i64::from(n.clamp(1, 365));
            // February 29 is skipped: after it (day 60 and later) the leap day shifts the count.
            days_from_civil(year, 1, 1) + n - 1 + i64::from(is_leap(year) && n >= 60)
        }
        Day::Julian0(n) => days_from_civil(year, 1, 1) + i64::from(n),
    };
    day * 86_400 + i64::from(c.time)
}

/// Reads the zone the process runs in: `TZ` (a zone name, `:name`, a file, or a POSIX rule; empty = UTC),
/// otherwise `/etc/localtime`. Unreadable means UTC.
fn load() -> Zone {
    zone_from(
        std::env::var("TZ").ok().as_deref(),
        Path::new("/etc/localtime"),
    )
}

/// [`load`] with the environment value and the default file given.
fn zone_from(tz: Option<&str>, default_file: &Path) -> Zone {
    let read = |p: &Path| std::fs::read(p).ok().and_then(|d| Zone::from_tzif(&d));
    match tz {
        None => read(default_file).unwrap_or_else(|| Zone::fixed(0)),
        Some("") => Zone::fixed(0),
        Some(tz) => {
            let name = tz.strip_prefix(':').unwrap_or(tz);
            zone_by_name(name)
                .or_else(|| Zone::from_posix(name))
                .or_else(|| read(default_file))
                .unwrap_or_else(|| Zone::fixed(0))
        }
    }
}

/// A zone by name (`Europe/Berlin`) from the system's zone database, or by absolute path.
fn zone_by_name(name: &str) -> Option<Zone> {
    let read = |p: PathBuf| std::fs::read(p).ok().and_then(|d| Zone::from_tzif(&d));
    if name.starts_with('/') {
        return read(PathBuf::from(name));
    }
    // A name never leaves the database folder.
    if name.is_empty()
        || name
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return None;
    }
    let dirs: Vec<PathBuf> = std::env::var_os("TZDIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .chain(
            [
                "/usr/share/zoneinfo",
                "/usr/lib/zoneinfo",
                "/usr/share/lib/zoneinfo",
            ]
            .map(PathBuf::from),
        )
        .collect();
    dirs.into_iter().find_map(|d| read(d.join(name)))
}

static LOCAL: OnceLock<Zone> = OnceLock::new();

/// Seconds the local wall clock is ahead of UTC at the Unix time `utc` (the machine's time zone; 0 where the zone
/// cannot be determined). Windows callers use the system's own conversion instead.
pub fn local_offset_secs(utc: i64) -> i32 {
    LOCAL.get_or_init(load).offset_at(utc)
}

/// The Unix time `utc` shifted to local wall clock time (see [`local_offset_secs`]).
pub fn to_local_secs(utc: i64) -> i64 {
    utc + i64::from(local_offset_secs(utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A version 2 TZif file with the given 64-bit transitions, types `(offset, is_dst)` and footer.
    fn tzif(transitions: &[(i64, u8)], types: &[(i32, bool)], footer: &str) -> Vec<u8> {
        let header = |version: u8, timecnt: usize| {
            let mut h = b"TZif".to_vec();
            h.push(version);
            h.extend([0u8; 15]);
            for n in [0, 0, 0, timecnt, types.len(), 4] {
                h.extend((n as u32).to_be_bytes());
            }
            h
        };
        let mut out = header(b'2', 0);
        // Version 1 section: no transitions, the types and abbreviations only.
        for (off, dst) in types {
            out.extend(off.to_be_bytes());
            out.extend([u8::from(*dst), 0]);
        }
        out.extend(b"ABC\0");
        out.extend(header(b'2', transitions.len()));
        for (t, _) in transitions {
            out.extend(t.to_be_bytes());
        }
        out.extend(transitions.iter().map(|(_, i)| *i));
        for (off, dst) in types {
            out.extend(off.to_be_bytes());
            out.extend([u8::from(*dst), 0]);
        }
        out.extend(b"ABC\0");
        out.extend(format!("\n{footer}\n").as_bytes());
        out
    }

    const BERLIN: &str = "CET-1CEST,M3.5.0,M10.5.0/3";

    /// 2026-07-01 12:00 UTC, 2026-12-01 12:00 UTC.
    const SUMMER: i64 = 1_782_907_200;
    const WINTER: i64 = 1_796_126_400;

    #[test]
    fn posix_rule_gives_daylight_saving_time() {
        let z = Zone::from_posix(BERLIN).unwrap();
        assert_eq!(z.offset_at(SUMMER), 7200);
        assert_eq!(z.offset_at(WINTER), 3600);
    }

    #[test]
    fn switch_instants_of_central_europe() {
        let z = Zone::from_posix(BERLIN).unwrap();
        // 2026-03-29 01:00 UTC: clocks go from 02:00 to 03:00; 2026-10-25 01:00 UTC: from 03:00 to 02:00.
        let spring = 1_774_746_000;
        assert_eq!(z.offset_at(spring - 1), 3600);
        assert_eq!(z.offset_at(spring), 7200);
        let autumn = 1_792_890_000;
        assert_eq!(z.offset_at(autumn - 1), 7200);
        assert_eq!(z.offset_at(autumn), 3600);
    }

    #[test]
    fn southern_hemisphere_and_fixed_zones() {
        // New Zealand: summer time around the new year.
        let nz = Zone::from_posix("NZST-12NZDT,M9.5.0,M4.1.0/3").unwrap();
        assert_eq!(nz.offset_at(WINTER), 13 * 3600);
        assert_eq!(nz.offset_at(SUMMER), 12 * 3600);
        let india = Zone::from_posix("IST-5:30").unwrap();
        assert_eq!(india.offset_at(SUMMER), 19_800);
        let west = Zone::from_posix("<-03>3").unwrap();
        assert_eq!(west.offset_at(SUMMER), -10_800);
        assert!(Zone::from_posix("nonsense").is_none());
        assert!(Zone::from_posix("CET-1CEST,M13.1.0,M10.5.0").is_none());
    }

    #[test]
    fn julian_day_rules() {
        // J60 is March 1 in every year (February 29 is not counted), plain 59 is March 1 only in leap years.
        let c = |n| Change {
            day: Day::Julian1(n),
            time: 0,
        };
        let leap = change_instant(2024, c(60));
        assert_eq!(leap, days_from_civil(2024, 3, 1) * 86_400);
        assert_eq!(
            change_instant(2025, c(60)),
            days_from_civil(2025, 3, 1) * 86_400
        );
        let zero = Change {
            day: Day::Julian0(59),
            time: 0,
        };
        assert_eq!(
            change_instant(2024, zero),
            days_from_civil(2024, 2, 29) * 86_400
        );
    }

    #[test]
    fn tzif_with_transitions_and_footer() {
        // CET until 2020-03-29 01:00 UTC (first transition to CEST); later instants follow the footer rule.
        let data = tzif(
            &[(1_000_000_000, 0), (1_585_443_600, 1)],
            &[(3600, false), (7200, true)],
            BERLIN,
        );
        let z = Zone::from_tzif(&data).unwrap();
        assert_eq!(z.offset_at(999_999_999), 3600);
        assert_eq!(z.offset_at(1_300_000_000), 3600);
        // After the last transition the footer decides.
        assert_eq!(z.offset_at(SUMMER), 7200);
        assert_eq!(z.offset_at(WINTER), 3600);
        // Far in the future (the 32-bit range is over).
        assert_eq!(z.offset_at(4_102_444_800 + 180 * 86_400), 7200);
    }

    #[test]
    fn tzif_without_footer_uses_the_last_transition() {
        let data = tzif(&[(0, 0), (100, 1)], &[(0, false), (-18_000, false)], "");
        let z = Zone::from_tzif(&data).unwrap();
        assert_eq!(z.offset_at(50), 0);
        assert_eq!(z.offset_at(100), -18_000);
        assert_eq!(z.offset_at(10_000_000_000), -18_000);
        // Before the first transition: the first standard time type.
        assert_eq!(z.offset_at(-5), 0);
    }

    #[test]
    fn bad_files_are_rejected() {
        assert!(Zone::from_tzif(b"").is_none());
        assert!(
            Zone::from_tzif(b"not a zone file at all, but long enough to have a header....")
                .is_none()
        );
        let data = tzif(&[(0, 0)], &[(0, false)], "");
        assert!(Zone::from_tzif(&data[..data.len() - 20]).is_none());
        // A transition naming a type that does not exist.
        let bad = tzif(&[(0, 5)], &[(0, false)], "");
        assert!(Zone::from_tzif(&bad).is_none());
    }

    #[test]
    fn tz_variable_forms() {
        let dir = std::env::temp_dir().join(format!("tangram-tz-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("zone");
        std::fs::write(
            &file,
            tzif(&[], &[(-18_000, false)], "EST5EDT,M3.2.0,M11.1.0"),
        )
        .unwrap();
        let none = dir.join("missing");
        // Unset: the default file; empty: UTC; a POSIX rule; an absolute path; garbage falls back to the file.
        assert_eq!(zone_from(None, &file).offset_at(SUMMER), -14_400);
        assert_eq!(zone_from(None, &none).offset_at(SUMMER), 0);
        assert_eq!(zone_from(Some(""), &file).offset_at(SUMMER), 0);
        assert_eq!(zone_from(Some(BERLIN), &none).offset_at(SUMMER), 7200);
        assert_eq!(
            zone_from(Some(file.to_str().unwrap()), &none).offset_at(WINTER),
            -18_000
        );
        assert_eq!(
            zone_from(Some("../../etc/x"), &file).offset_at(WINTER),
            -18_000
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real database of the machine, where there is one.
    #[cfg(unix)]
    #[test]
    fn system_database_agrees_with_the_rule() {
        let Some(z) = zone_by_name("Europe/Berlin") else {
            return;
        };
        assert_eq!(z.offset_at(SUMMER), 7200);
        assert_eq!(z.offset_at(WINTER), 3600);
        // Beyond the explicit transitions of a "slim" file only the footer knows the offset.
        assert_eq!(z.offset_at(4_102_444_800 + 180 * 86_400), 7200);
    }
}
