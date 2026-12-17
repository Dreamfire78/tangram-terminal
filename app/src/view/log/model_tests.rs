use super::*;
use tangram_config::default_log_rules;
use tangram_layout::{LogFilter, LogPattern};

fn rules() -> RuleSet {
    RuleSet::new(&default_log_rules())
}

#[test]
fn stream_lines_keep_their_numbers_and_channels() {
    use tangram_proto::pipe::{Channel, StreamEnd};
    let r = rules();
    let mut m = LogLines::with_max(4);
    m.numbered_by_start = true;
    m.reset(Vec::new(), 0);
    let line = |i: u64, c: Channel| stream_line(&format!("l{i}"), i, c, &r);
    m.append(vec![line(0, Channel::Out), line(1, Channel::Err)], &r, None);
    // Lines left out (the feed was full) keep the numbers of the ones after them right.
    m.push_marker(Marker::StreamSkipped(3));
    m.append(vec![line(5, Channel::Out)], &r, None);
    m.push_marker(Marker::StreamEnd(StreamEnd::Exit(3)));
    // The memory bound dropped the first line.
    assert_eq!(m.len(), 4);
    let nums: Vec<Option<u64>> = (m.first_seq()..m.end_seq())
        .map(|s| m.get(s).and_then(|l| m.number(l)))
        .collect();
    assert_eq!(nums, vec![Some(2), None, Some(6), None]);
    // Standard error off: the markers stay.
    let f = Filter {
        hidden_channels: [false, true],
        ..Filter::default()
    };
    m.set_filter(f);
    m.refresh();
    assert_eq!(
        texts(&m),
        vec![
            Marker::StreamSkipped(3).text().resolve(),
            "l5".to_owned(),
            Marker::StreamEnd(StreamEnd::Exit(3)).text().resolve()
        ]
    );
    // Saving writes what is shown, without the markers.
    assert_eq!(m.shown_text(), "l5\n");
}

/// Lines of `text` starting at `start` (complete lines only at the end, like a whole read).
fn lines(text: &str, start: u64) -> Vec<NewLine> {
    read_lines(text, start, false, false, &rules())
}

fn texts(m: &LogLines) -> Vec<String> {
    (0..m.shown_len())
        .filter_map(|i| m.shown(i))
        .filter_map(|s| m.get(s))
        .map(|l| l.text.to_string())
        .collect()
}

fn filter(show: &str, hide: &str, hidden: &[&str], context: u8) -> Filter {
    Filter::new(
        &LogFilter {
            open: true,
            folded: false,
            hidden_levels: hidden.iter().map(|s| s.to_string()).collect(),
            show: LogPattern {
                text: show.into(),
                ..Default::default()
            },
            hide: LogPattern {
                text: hide.into(),
                ..Default::default()
            },
            context,
        },
        &RuleSet::default(),
    )
    .unwrap()
}

#[test]
fn splitting_lines() {
    let r = rules();
    let v = read_lines("a\r\nbb\nccc", 10, false, false, &r);
    let t: Vec<(&str, u64, u64, bool)> = v
        .iter()
        .map(|l| (&*l.text, l.start, l.end, l.complete))
        .collect();
    assert_eq!(
        t,
        [
            ("a", 10, 13, true),
            ("bb", 13, 16, true),
            ("ccc", 16, 19, false)
        ]
    );
    // Starting inside a line: the first piece goes; an open tail is dropped if asked.
    let v = read_lines("xx\nyy\nzz", 0, true, true, &r);
    assert_eq!(v.len(), 1);
    assert_eq!((&*v[0].text, v[0].start), ("yy", 3));
    // No line break at all: one (cut) line.
    let long = "q".repeat(MAX_LINE_BYTES + 10);
    let v = read_lines(&long, 5, true, true, &r);
    assert_eq!(v.len(), 1);
    assert!(v[0].text.ends_with(" …"));
    assert_eq!(v[0].end, 5 + long.len() as u64);
}

#[test]
fn lines_without_a_level_word_have_no_level() {
    let mut m = LogLines::new();
    let r = rules();
    m.reset(
        lines(
            "INFO start
ERROR boom
java.lang.IllegalStateException: x
    at a.B.c(B.java:1)
INFO next
",
            0,
        ),
        200,
    );
    let levels: Vec<_> = (m.first_seq()..m.end_seq())
        .map(|s| m.get(s).and_then(|l| l.level))
        .collect();
    // 0 error, 2 info
    assert_eq!(levels, [Some(2), Some(0), None, None, Some(2)]);
    assert_eq!(m.counts()[..4], [1, 0, 2, 0]);
    assert_eq!(m.counts()[filter::NO_LEVEL], 2);
    // Appended lines: no level from the line above either.
    m.append(
        lines(
            "ERROR again
  more
",
            200,
        ),
        &r,
        None,
    );
    assert_eq!(m.get(m.end_seq() - 1).and_then(|l| l.level), None);
}

#[test]
fn open_last_line_is_continued() {
    let mut m = LogLines::new();
    let r = rules();
    m.reset(lines("one\ntw", 0), 6);
    assert_eq!(m.len(), 2);
    let n = m.append(lines("o ERROR\nthree\n", 6), &r, None);
    assert_eq!(n, 2);
    assert_eq!(texts(&m), ["one", "two ERROR", "three"]);
    assert_eq!(m.get(m.first_seq() + 1).and_then(|l| l.level), Some(0));
    // Data already in the window (e.g. after reading the end again) is skipped.
    m.append(lines("three\n", 14), &r, None);
    assert_eq!(m.len(), 3);
    assert_eq!(m.number(m.get(m.end_seq() - 1).unwrap()), Some(3));
}

#[test]
fn loading_above_keeps_numbers_and_fixes_levels() {
    let r = rules();
    let mut m = LogLines::new();
    // The file: "ERROR a\n  cont\nINFO b\n", window starts at "  cont".
    m.reset(lines("  cont\nINFO b\n", 8), 22);
    assert_eq!(m.get(m.first_seq()).and_then(|l| l.level), None);
    assert_eq!(
        m.number(m.get(m.first_seq()).unwrap()),
        None,
        "not counted yet"
    );
    let (generation, from, to) = m.above_range().unwrap();
    assert_eq!((generation, from, to), (0, 0, 8));
    let first_seq = m.first_seq();
    m.prepend(
        generation,
        to,
        read_lines("ERROR a\n", from, from > 0, false, &r),
    );
    assert_eq!(m.first_seq(), first_seq - 1);
    assert_eq!(texts(&m), ["ERROR a", "  cont", "INFO b"]);
    assert_eq!(
        m.get(first_seq).and_then(|l| l.level),
        None,
        "the continuation line does not inherit"
    );
    assert_eq!(m.get(first_seq - 1).and_then(|l| l.level), Some(0));
    assert!(m.above_range().is_none(), "start of the file reached");
    // Line numbers once the lines before the window are counted.
    m.set_first_number(0, 0, 0);
    assert_eq!(m.number(m.get(first_seq + 1).unwrap()), Some(3));
    // A stale result (window changed) is ignored.
    m.prepend(0, 99, lines("x\n", 97));
    assert_eq!(m.len(), 3);
}

#[test]
fn memory_bound_drops_the_far_side() {
    let r = rules();
    let mut text = String::new();
    for i in 0..10 {
        text.push_str(&format!("line {i}\n"));
    }
    let start = 1000;
    let mut m = LogLines::with_max(6);
    m.reset(lines(&text[..35], start), start + 35); // lines 0..5 (7 bytes each)
    assert_eq!(m.len(), 5);
    // Following: the oldest lines go.
    m.append(lines(&text[35..56], start + 35), &r, None);
    assert_eq!(texts(&m).first().map(String::as_str), Some("line 2"));
    assert_eq!(m.len(), 6);
    // Paused on the first line: new lines are not kept, the window is cut at the bottom.
    let keep = Some(m.first_seq());
    let n = m.append(lines(&text[56..63], start + 56), &r, keep);
    assert_eq!(n, 1);
    assert!(m.bottom_cut);
    assert_eq!(texts(&m).last().map(String::as_str), Some("line 7"));
    // While cut, following only counts.
    assert_eq!(m.append(lines(&text[63..70], start + 63), &r, keep), 1);
    assert_eq!(m.follow_end, start + 70);
    // Loading below fills up again (dropping at the top), until the end is reached.
    let (generation, from) = m.below_from().unwrap();
    assert_eq!(from, start + 56);
    m.extend_below(generation, from, lines(&text[56..70], from));
    assert!(!m.bottom_cut);
    assert_eq!(
        texts(&m),
        ["line 4", "line 5", "line 6", "line 7", "line 8", "line 9"]
    );
    // Loading above drops at the bottom.
    let (generation, a, b) = m.above_range().unwrap();
    assert_eq!(b, start + 28);
    m.prepend(
        generation,
        b,
        read_lines(&text[21..28], a.max(start + 21), false, false, &r),
    );
    assert_eq!(texts(&m).first().map(String::as_str), Some("line 3"));
    assert!(m.bottom_cut);
    assert_eq!(m.len(), 6);
}

#[test]
fn skipped_data_cuts_the_window() {
    let r = rules();
    let mut m = LogLines::new();
    m.reset(
        lines(
            "a
b
", 0,
        ),
        4,
    );
    m.skip(1000);
    assert!(m.bottom_cut);
    assert_eq!(m.follow_end, 1000);
    // Data after the gap only counts; loading below continues at the window end.
    assert_eq!(
        m.append(
            lines(
                "x
", 1000
            ),
            &r,
            None
        ),
        1
    );
    assert_eq!(m.len(), 2);
    assert_eq!(m.below_from(), Some((0, 4)));
}

#[test]
fn truncation_and_rotation_start_a_new_generation() {
    let r = rules();
    let mut m = LogLines::new();
    m.reset(lines("a\nb\n", 0), 4);
    m.new_generation(Marker::Truncated);
    m.append(lines("c\n", 0), &r, None);
    assert_eq!(
        texts(&m),
        ["a", "b", &Marker::Truncated.text().resolve(), "c"]
    );
    let c = m.get(m.end_seq() - 1).unwrap();
    assert_eq!(c.generation, 1);
    assert_eq!(m.number(c), Some(1), "numbering starts again");
    assert!(m.number(m.get(m.end_seq() - 2).unwrap()).is_none());
    m.new_generation(Marker::Rotated);
    m.append(lines("d\n", 0), &r, None);
    assert_eq!(m.generation, 2);
    assert_eq!(texts(&m).len(), 6);
    // Lines of old generations never load more.
    let mut m2 = LogLines::with_max(2);
    m2.reset(lines("x\n", 50), 52);
    m2.new_generation(Marker::Rotated);
    m2.append(lines("y\n", 0), &r, None);
    assert_eq!(m2.len(), 2);
    assert!(m2.above_range().is_none(), "the first line is the marker");
}

#[test]
fn filter_show_hide_level_and_context() {
    let r = rules();
    let mut m = LogLines::new();
    m.reset(
        lines(
            "INFO GET /a\nDEBUG GET /health\nWARN slow\nINFO GET /health\nERROR boom\n    at x\nINFO done\n",
            0,
        ),
        100,
    );
    m.refresh();
    assert_eq!(m.shown_len(), 7);
    assert!(m.set_filter(filter("", "/health", &[], 0)).is_none());
    m.refresh();
    assert_eq!(
        texts(&m),
        [
            "INFO GET /a",
            "WARN slow",
            "ERROR boom",
            "    at x",
            "INFO done"
        ]
    );
    m.set_filter(filter("", "", &["info", "debug"], 0));
    m.refresh();
    assert_eq!(texts(&m), ["WARN slow", "ERROR boom", "    at x"]);
    m.set_filter(filter("boom", "", &[], 1));
    m.refresh();
    assert_eq!(texts(&m), ["INFO GET /health", "ERROR boom", "    at x"]);
    // New lines are filtered as they come.
    m.append(lines("INFO boom again\n", 100), &r, None);
    m.refresh();
    assert_eq!(
        texts(&m).last().map(String::as_str),
        Some("INFO boom again")
    );
    assert_eq!(
        m.shown_len(),
        5,
        "context of the new hit pulls in the line above"
    );
    // Copy the shown lines between two lines.
    let a = m.shown(0).unwrap();
    let b = m.shown(1).unwrap();
    assert_eq!(m.text_between(b, a), "INFO GET /health\nERROR boom\n");
}

#[test]
fn big_windows_filter_in_a_worker() {
    let r = rules();
    let mut text = String::new();
    for i in 0..(SYNC_FILTER_LINES + 10) {
        text.push_str(if i % 2 == 0 { "INFO x\n" } else { "DEBUG y\n" });
    }
    let mut m = LogLines::new();
    m.reset(lines(&text, 0), text.len() as u64);
    m.refresh();
    let snap = m.set_filter(filter("", "", &["debug"], 0)).expect("worker");
    // Meanwhile a line arrives.
    m.append(
        lines("DEBUG late\nINFO late\n", text.len() as u64),
        &r,
        None,
    );
    let res = recompute(snap, None, &m.filter().clone(), m.filter_gen());
    m.apply(res, &r);
    m.refresh();
    assert_eq!(m.shown_len(), (SYNC_FILTER_LINES + 10) / 2 + 1);
    assert_eq!(texts(&m).last().map(String::as_str), Some("INFO late"));
    // A result for an older filter is dropped.
    let snap = m.set_filter(filter("", "", &[], 0)).expect("worker");
    let old = recompute(
        snap,
        None,
        &filter("", "", &["info"], 0),
        m.filter_gen() - 1,
    );
    m.apply(old, &r);
    m.refresh();
    assert_eq!(
        m.shown_len(),
        m.len(),
        "the inactive filter shows all at once"
    );
}

#[test]
fn new_rules_relevel_everything() {
    let mut m = LogLines::new();
    m.reset(lines("ALARM a\n  b\nINFO c\n", 0), 20);
    assert_eq!(m.counts()[filter::NO_LEVEL], 2);
    let rules = RuleSet::new(&[tangram_config::LogRule {
        level: Some("error".into()),
        ..tangram_config::LogRule::new("alarm", "ALARM")
    }]);
    assert!(m.set_rules(&rules).is_none());
    let levels: Vec<_> = (m.first_seq()..m.end_seq())
        .map(|s| m.get(s).and_then(|l| l.level))
        .collect();
    // INFO is no rule any more: no level (and nothing is inherited).
    assert_eq!(levels, [Some(0), None, None]);
    assert_eq!(m.counts()[..4], [1, 0, 0, 0]);
    assert_eq!(m.counts()[filter::NO_LEVEL], 2);
}

#[test]
fn splitting_wide_lines() {
    let r = rules();
    // "\u{FEFF}ä€\r\n" is 5 UTF-16 units = 10 bytes; the emoji is two units.
    let v = read_lines_enc("\u{FEFF}ä€\r\n😀x", 0, false, false, true, &r);
    let t: Vec<(&str, u64, u64, bool)> = v
        .iter()
        .map(|l| (&*l.text, l.start, l.end, l.complete))
        .collect();
    assert_eq!(t, [("ä€", 0, 10, true), ("😀x", 10, 16, false)]);
    // Starting inside a line: offsets continue after the dropped piece.
    let v = read_lines_enc("ab\nä€\n", 20, true, false, true, &r);
    assert_eq!((&*v[0].text, v[0].start, v[0].end), ("ä€", 26, 32));
}

#[test]
fn only_error_filter_shows_only_error_lines() {
    let mut m = LogLines::new();
    m.reset(
        lines(
            "ERROR boom\nplain a\nplain b\nWARN slow\nplain c\nERROR again\n",
            0,
        ),
        100,
    );
    let hide = ["warning", "info", "debug", "none"];
    m.set_filter(filter("", "", &hide, 0));
    m.refresh();
    assert_eq!(texts(&m), ["ERROR boom", "ERROR again"]);
    m.set_filter(filter("", "", &hide, 1));
    m.refresh();
    assert_eq!(m.counts()[0], 2);
    assert!(m.shown_len() > 2);
}
