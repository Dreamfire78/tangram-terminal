//! Texts of the system views: sizes and rates with automatic units. All of them are catalog texts or
//! numbers formatted for the language when they are drawn (comma in German, point in English).

use tangram_i18n::{Text, t};

/// A decimal number in the format of the language: `decimals` digits after the separator.
pub(crate) fn number(v: f64, decimals: usize) -> Text {
    Text::decimal(v, decimals)
}

/// The unit symbols, smallest first.
fn unit_text(unit: usize) -> Text {
    match unit {
        0 => t::sys::unit_b(),
        1 => t::sys::unit_kb(),
        2 => t::sys::unit_mb(),
        3 => t::sys::unit_gb(),
        _ => t::sys::unit_tb(),
    }
}

/// Number of units (B, kB, MB, GB, TB).
const UNIT_COUNT: usize = 5;

/// Index into the units that suits `bytes` (value below 1024 in that unit if possible).
fn unit_of(bytes: f64) -> usize {
    let mut v = bytes.abs();
    let mut unit = 0;
    while v >= 1024.0 && unit + 1 < UNIT_COUNT {
        v /= 1024.0;
        unit += 1;
    }
    unit
}

/// Rounds down to `decimals` digits (so "9,96" does not become "10,0").
fn floor_to(x: f64, decimals: usize) -> f64 {
    let f = 10f64.powi(decimals as i32);
    (x * f).floor() / f
}

/// "512 B", "80 kB", "1,2 MB", "31 GB": binary steps, one decimal below 10, none above;
/// bytes are whole numbers.
pub(crate) fn bytes(v: f64) -> Text {
    let v = if v.is_finite() { v.max(0.0) } else { 0.0 };
    let unit = unit_of(v);
    let x = v / 1024f64.powi(unit as i32);
    let value = if unit == 0 {
        number(x, 0)
    } else if x < 10.0 {
        number(floor_to(x, 1), 1)
    } else {
        number(x.floor(), 0)
    };
    t::sys::size(unit_text(unit), value)
}

/// "1,2 MB/s".
pub(crate) fn rate(v: f64) -> Text {
    t::sys::rate(bytes(v))
}

/// "9,8 / 31,9 GB": both values in the unit of the total, one decimal.
pub(crate) fn used_of_total(used: u64, total: u64) -> Text {
    let unit = unit_of(total as f64);
    let div = 1024f64.powi(unit as i32);
    let dec = usize::from(unit > 0);
    t::sys::pair(
        number(total as f64 / div, dec),
        unit_text(unit),
        number(used as f64 / div, dec),
    )
}

/// "12\u{a0}%" (whole percent; "12%" in English).
pub(crate) fn percent(v: f32) -> Text {
    t::sys::percent(number(f64::from(v.clamp(0.0, 100.0)).round(), 0))
}

/// "12,3" for the CPU column of the process list.
pub(crate) fn cpu_cell(v: f32) -> Text {
    number(f64::from(v.clamp(0.0, 100.0)), 1)
}

/// "jetzt" / "now", "vor 12 s", "vor 2 min".
pub(crate) fn ago(secs: u64) -> Text {
    match secs {
        0 => t::sys::ago_now(),
        1..=59 => t::sys::ago_seconds(secs),
        _ => t::sys::ago_minutes(secs / 60),
    }
}

/// How long a machine has been up: "12 T 3 h" from one day on, "3 h 12 min" from one hour on,
/// below that "12 min". The smaller unit is cut off, not rounded.
pub(crate) fn uptime(secs: u64) -> Text {
    let days = secs / 86_400;
    let hours = secs % 86_400 / 3600;
    let minutes = secs % 3600 / 60;
    if days > 0 {
        t::sys::uptime_days(days, hours)
    } else if hours > 0 {
        t::sys::uptime_hours(hours, minutes)
    } else {
        t::sys::uptime_minutes(minutes)
    }
}

/// A "nice" upper limit for an axis: 1, 2 or 5 times a power of ten in the unit of `v`
/// (binary steps between units).
pub(crate) fn nice_max(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        return 1.0;
    }
    let base = 1024f64.powi(unit_of(v) as i32);
    let x = v / base;
    let n = [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0]
        .into_iter()
        .find(|s| *s >= x)
        .unwrap_or(1024.0);
    n * base
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::{Lang, with_language};

    fn de(t: Text) -> String {
        t.resolve_in(Lang::De)
    }

    fn en(t: Text) -> String {
        t.resolve_in(Lang::En)
    }

    #[test]
    fn sizes_with_automatic_units() {
        assert_eq!(de(bytes(0.0)), "0 B");
        assert_eq!(de(bytes(512.0)), "512 B");
        assert_eq!(de(bytes(1023.0)), "1023 B");
        assert_eq!(de(bytes(1024.0)), "1,0 kB");
        assert_eq!(de(bytes(80.0 * 1024.0)), "80 kB");
        assert_eq!(de(bytes(1.2 * 1024.0 * 1024.0)), "1,2 MB");
        assert_eq!(de(bytes(9.96 * 1024.0 * 1024.0)), "9,9 MB", "rounds down");
        assert_eq!(de(bytes(31.9 * 1024f64.powi(3))), "31 GB");
        assert_eq!(de(bytes(-5.0)), "0 B");
        assert_eq!(de(bytes(f64::NAN)), "0 B");
        assert_eq!(de(rate(1.5 * 1024.0 * 1024.0)), "1,5 MB/s");
    }

    #[test]
    fn uptime_at_the_limits() {
        assert_eq!(de(uptime(0)), "0 min");
        assert_eq!(de(uptime(59)), "0 min");
        assert_eq!(de(uptime(60)), "1 min");
        assert_eq!(de(uptime(3599)), "59 min");
        assert_eq!(de(uptime(3600)), "1 h 0 min");
        assert_eq!(de(uptime(3 * 3600 + 12 * 60 + 59)), "3 h 12 min");
        assert_eq!(de(uptime(86_399)), "23 h 59 min");
        assert_eq!(de(uptime(86_400)), "1 T 0 h");
        assert_eq!(de(uptime(12 * 86_400 + 3 * 3600 + 3599)), "12 T 3 h");
        assert_eq!(en(uptime(12 * 86_400 + 3 * 3600)), "12 d 3 h");
        assert_eq!(en(uptime(3 * 3600 + 12 * 60)), "3 h 12 min");
        assert_eq!(en(uptime(12 * 60)), "12 min");
    }

    #[test]
    fn english_uses_the_decimal_point() {
        assert_eq!(en(bytes(1.2 * 1024.0 * 1024.0)), "1.2 MB");
        assert_eq!(en(rate(1.5 * 1024.0 * 1024.0)), "1.5 MB/s");
        assert_eq!(en(cpu_cell(3.12)), "3.1");
        assert_eq!(en(percent(12.4)), "12%");
        assert_eq!(en(used_of_total(98, 319)), "98 / 319 B");
    }

    #[test]
    fn texts_follow_a_language_switch() {
        // The same Text, resolved in two languages (what happens on a switch).
        let size = bytes(2.5 * 1024.0 * 1024.0);
        assert_eq!(size.resolve_in(Lang::En), "2.5 MB");
        assert_eq!(size.resolve_in(Lang::De), "2,5 MB");
        assert_eq!(with_language(Lang::De, || size.resolve()), "2,5 MB");
    }

    #[test]
    fn memory_pairs_share_the_unit() {
        let gb = 1024u64.pow(3);
        assert_eq!(
            de(used_of_total(gb * 98 / 10, gb * 319 / 10)),
            "9,8 / 31,9 GB"
        );
        assert_eq!(
            en(used_of_total(gb * 98 / 10, gb * 319 / 10)),
            "9.8 / 31.9 GB"
        );
        assert_eq!(de(used_of_total(0, 0)), "0 / 0 B");
        assert_eq!(de(used_of_total(300 * 1024 * 1024, gb)), "0,3 / 1,0 GB");
    }

    #[test]
    fn percents_and_times() {
        assert_eq!(de(percent(12.4)), "12\u{a0}%");
        assert_eq!(de(percent(150.0)), "100\u{a0}%");
        assert_eq!(de(cpu_cell(3.12)), "3,1");
        assert_eq!(de(ago(0)), "jetzt");
        assert_eq!(de(ago(12)), "vor 12 s");
        assert_eq!(de(ago(125)), "vor 2 min");
        assert_eq!(en(ago(0)), "now");
        assert_eq!(en(ago(12)), "12 s ago");
        assert_eq!(en(ago(125)), "2 min ago");
    }

    #[test]
    fn axis_limits_are_round() {
        assert_eq!(nice_max(0.0), 1.0);
        assert_eq!(nice_max(3.0), 5.0);
        assert_eq!(nice_max(70.0 * 1024.0), 100.0 * 1024.0);
        assert_eq!(nice_max(1.1 * 1024.0 * 1024.0), 2.0 * 1024.0 * 1024.0);
        assert_eq!(nice_max(1024.0 * 1024.0), 1024.0 * 1024.0);
    }
}
