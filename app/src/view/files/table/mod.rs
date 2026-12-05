//! CSV/TSV as a table: records and fields after RFC 4180, delimiter and header
//! detection, sorting (numbers numerically, otherwise natural order) and filtering. The text is
//! kept once; rows are byte offsets into it, so a million rows cost a few megabytes on top.
//! Fields are split only for the rows on screen.

pub(crate) mod paint;

use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::Arc;

use tangram_i18n::{Text, t};

/// Menu label of a delimiter.
type DelimLabel = fn() -> Text;

/// Delimiters offered in the menu (and detected): byte, menu label.
pub(crate) const DELIMITERS: &[(u8, DelimLabel)] = &[
    (b';', t::files::delim_semicolon),
    (b',', t::files::delim_comma),
    (b'\t', t::files::delim_tab),
    (b'|', t::files::delim_pipe),
];

/// Lines looked at for detection.
const SAMPLE_LINES: usize = 50;

/// Short name of a delimiter for the status line.
pub(crate) fn delimiter_name(d: u8) -> Text {
    match d {
        b';' => t::files::delim_name_semicolon(),
        b',' => t::files::delim_name_comma(),
        b'\t' => t::files::delim_name_tab(),
        b'|' => t::files::delim_name_pipe(),
        _ => Text::data("?"),
    }
}

/// The delimiter that splits the first lines most consistently into more than one field.
/// `tsv`: the file name says tab (preferred when it splits at all).
pub(crate) fn detect_delimiter(text: &str, tsv: bool) -> u8 {
    let starts = record_starts_limited(text, b'\n', SAMPLE_LINES);
    let mut best = (b',', 0usize, 0usize); // delimiter, rows with the mode count, mode count
    for &(d, _) in DELIMITERS {
        let counts: Vec<usize> = (0..starts.len())
            .map(|i| record_at(text, &starts, i))
            .filter(|r| !r.trim().is_empty())
            .map(|r| count_outside_quotes(r, d))
            .collect();
        let Some(mode) = mode_of(&counts) else {
            continue;
        };
        if mode == 0 {
            continue;
        }
        let consistent = counts.iter().filter(|&&c| c == mode).count();
        if tsv && d == b'\t' {
            return d;
        }
        if consistent > best.1 || (consistent == best.1 && mode > best.2) {
            best = (d, consistent, mode);
        }
    }
    if tsv && best.1 == 0 { b'\t' } else { best.0 }
}

fn mode_of(v: &[usize]) -> Option<usize> {
    let mut sorted = v.to_vec();
    sorted.sort_unstable();
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < sorted.len() {
        let mut j = i;
        while j < sorted.len() && sorted[j] == sorted[i] {
            j += 1;
        }
        if best.is_none_or(|b| j - i > b.1 || (j - i == b.1 && sorted[i] > b.0)) {
            best = Some((sorted[i], j - i));
        }
        i = j;
    }
    best.map(|b| b.0)
}

fn count_outside_quotes(line: &str, d: u8) -> usize {
    let mut quoted = false;
    let mut n = 0;
    for &b in line.as_bytes() {
        if b == b'"' {
            quoted = !quoted;
        } else if b == d && !quoted {
            n += 1;
        }
    }
    n
}

/// Start offsets of the records (a newline inside quotes belongs to the field), plus the end
/// of the text as the last entry. A trailing newline does not start an empty record.
pub(crate) fn record_starts(text: &str) -> Vec<usize> {
    record_starts_limited(text, b'\n', usize::MAX)
}

fn record_starts_limited(text: &str, nl: u8, limit: usize) -> Vec<usize> {
    let b = text.as_bytes();
    let mut starts = Vec::new();
    // Skip a UTF-8 BOM (tangram-fs removes it, but text may come from elsewhere).
    let first = if text.starts_with('\u{feff}') { 3 } else { 0 };
    if first < b.len() {
        starts.push(first);
    }
    let mut quoted = false;
    let mut i = first;
    while i < b.len() && starts.len() <= limit {
        let c = b[i];
        if c == b'"' {
            quoted = !quoted;
        } else if c == nl && !quoted && i + 1 < b.len() {
            starts.push(i + 1);
        }
        i += 1;
    }
    if starts.len() > limit {
        starts.truncate(limit);
        let end = starts.last().map_or(b.len(), |&s| {
            b[s..]
                .iter()
                .position(|&c| c == nl)
                .map_or(b.len(), |p| s + p)
        });
        starts.push(end);
    } else {
        starts.push(b.len());
    }
    starts
}

/// Record `i` without its line break.
fn record_at<'a>(text: &'a str, starts: &[usize], i: usize) -> &'a str {
    let (Some(&a), Some(&b)) = (starts.get(i), starts.get(i + 1)) else {
        return "";
    };
    let s = text.get(a..b).unwrap_or_default();
    s.strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s))
        .unwrap_or(s)
}

/// Splits a record into fields after RFC 4180 (quotes, `""` inside quotes).
pub(crate) fn fields(record: &str, d: u8) -> Vec<Cow<'_, str>> {
    let b = record.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        if i < b.len() && b[i] == b'"' {
            // Quoted field: up to the closing quote; text after it up to the delimiter is kept.
            let mut s = String::new();
            let mut j = i + 1;
            let mut seg = j;
            loop {
                match b[j..].iter().position(|&c| c == b'"') {
                    None => {
                        s.push_str(&record[seg..]);
                        j = b.len();
                        break;
                    }
                    Some(p) => {
                        let q = j + p;
                        s.push_str(&record[seg..q]);
                        if b.get(q + 1) == Some(&b'"') {
                            s.push('"');
                            j = q + 2;
                            seg = j;
                        } else {
                            j = q + 1;
                            break;
                        }
                    }
                }
            }
            let end = b[j..]
                .iter()
                .position(|&c| c == d)
                .map_or(b.len(), |p| j + p);
            s.push_str(&record[j..end]);
            out.push(Cow::Owned(s));
            if end >= b.len() {
                break;
            }
            i = end + 1;
        } else {
            let end = b[i..]
                .iter()
                .position(|&c| c == d)
                .map_or(b.len(), |p| i + p);
            out.push(Cow::Borrowed(&record[i..end]));
            if end >= b.len() {
                break;
            }
            i = end + 1;
        }
    }
    out
}

/// A number in a cell: `1.5`, `-3`, `1,5` (decimal comma), `12 %`, `1e3`.
pub(crate) fn number(s: &str) -> Option<f64> {
    let t = s.trim().trim_end_matches('%').trim_end();
    if t.is_empty() || !t.bytes().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if let Ok(v) = t.parse::<f64>() {
        return v.is_finite().then_some(v);
    }
    if t.contains(',') && !t.contains('.') && t.matches(',').count() == 1 {
        return t
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite());
    }
    None
}

/// Whether the first record is a header: none of its cells is a number or empty, and the data
/// below has numbers in a column, or its cells differ from the second record's in kind.
pub(crate) fn detect_header(first: &[Cow<'_, str>], rest: &[Vec<Cow<'_, str>>]) -> bool {
    if first.is_empty()
        || first
            .iter()
            .any(|c| c.trim().is_empty() || number(c).is_some())
    {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let numeric_below = (0..first.len()).any(|c| {
        rest.iter()
            .any(|r| r.get(c).is_some_and(|v| number(v).is_some()))
    });
    if numeric_below {
        return true;
    }
    // All text: a header has distinct names, and no data row repeats them.
    let mut names: Vec<String> = first.iter().map(|c| c.trim().to_lowercase()).collect();
    names.sort();
    names.dedup();
    names.len() == first.len()
        && !rest
            .iter()
            .any(|r| r.iter().zip(first).all(|(a, b)| a.trim() == b.trim()))
}

/// A parsed table (cheap to share with background jobs).
#[derive(Debug)]
pub(crate) struct Table {
    text: Arc<str>,
    starts: Vec<usize>,
    pub delim: u8,
    /// Columns (most fields of a record in the first rows; rows may have fewer or more).
    pub cols: usize,
    /// The first record was detected as a header.
    pub detected_header: bool,
}

impl Table {
    /// Parses `text`; `delim`: `None` detects it.
    pub fn parse(text: Arc<str>, delim: Option<u8>, tsv: bool) -> Self {
        let delim = delim.unwrap_or_else(|| detect_delimiter(&text, tsv));
        let starts = record_starts(&text);
        let mut t = Self {
            text,
            starts,
            delim,
            cols: 0,
            detected_header: false,
        };
        let sample: Vec<Vec<Cow<'_, str>>> = (0..t.records().min(200)).map(|i| t.row(i)).collect();
        let cols = sample.iter().map(Vec::len).max().unwrap_or(0);
        let header = sample
            .first()
            .is_some_and(|first| detect_header(first, &sample[1..]));
        t.cols = cols.max(1);
        t.detected_header = header;
        t
    }

    pub fn text(&self) -> &Arc<str> {
        &self.text
    }

    /// Records including a header row.
    pub fn records(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    /// Fields of record `i`.
    pub fn row(&self, i: usize) -> Vec<Cow<'_, str>> {
        fields(record_at(&self.text, &self.starts, i), self.delim)
    }

    /// One field (empty if the record is shorter).
    #[cfg(test)]
    pub fn cell(&self, i: usize, col: usize) -> String {
        self.row(i)
            .get(col)
            .map(|c| c.to_string())
            .unwrap_or_default()
    }
}

/// Sort key of a cell.
#[derive(Debug, Clone, PartialEq)]
enum Key {
    Num(f64),
    Text(String),
    Empty,
}

fn cmp_keys(a: &Key, b: &Key) -> Ordering {
    match (a, b) {
        (Key::Num(x), Key::Num(y)) => x.total_cmp(y),
        (Key::Text(x), Key::Text(y)) => tangram_fs::natural_cmp(x, y),
        // Numbers before text, empty cells last.
        (Key::Num(_), _) | (Key::Text(_), Key::Empty) => Ordering::Less,
        (_, Key::Num(_)) | (Key::Empty, Key::Text(_)) => Ordering::Greater,
        (Key::Empty, Key::Empty) => Ordering::Equal,
    }
}

/// Data rows (record indices, without the header) in display order: sorted by column `col`
/// (`None`: file order), `desc` reverses. Stable: equal cells keep the file order.
pub(crate) fn sort_rows(t: &Table, header: bool, col: Option<usize>, desc: bool) -> Vec<u32> {
    let first = usize::from(header);
    let rows: Vec<u32> = (first..t.records()).map(|i| i as u32).collect();
    let Some(col) = col else {
        return rows;
    };
    let mut keyed: Vec<(Key, u32)> = rows
        .into_iter()
        .map(|i| {
            let v = t.row(i as usize);
            let cell = v.get(col).map(|c| c.trim()).unwrap_or_default();
            let key = if cell.is_empty() {
                Key::Empty
            } else if let Some(n) = number(cell) {
                Key::Num(n)
            } else {
                Key::Text(cell.to_lowercase())
            };
            (key, i)
        })
        .collect();
    keyed.sort_by(|a, b| {
        let o = cmp_keys(&a.0, &b.0);
        let o = if desc && !matches!((&a.0, &b.0), (Key::Empty, _) | (_, Key::Empty)) {
            o.reverse()
        } else {
            o
        };
        o.then(a.1.cmp(&b.1))
    });
    keyed.into_iter().map(|k| k.1).collect()
}

/// The rows of `order` that have `query` in any cell (without case).
pub(crate) fn filter_rows(t: &Table, order: &[u32], query: &str) -> Vec<u32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return order.to_vec();
    }
    order
        .iter()
        .copied()
        .filter(|&i| {
            let rec = record_at(&t.text, &t.starts, i as usize);
            // Fast pre-check on the raw record, then the real fields (quotes).
            rec.to_lowercase().contains(&q)
                && fields(rec, t.delim)
                    .iter()
                    .any(|f| f.to_lowercase().contains(&q))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(s: &str) -> Table {
        Table::parse(Arc::from(s), None, false)
    }

    #[test]
    fn rfc4180_fields() {
        let f = fields(r#"a,"b,c","d ""e""",,f"#, b',');
        assert_eq!(f, ["a", "b,c", "d \"e\"", "", "f"]);
        assert_eq!(fields("", b','), [""]);
        assert_eq!(fields("x;", b';'), ["x", ""]);
        // Unclosed quote: the rest of the record is the field.
        assert_eq!(fields(r#""open,x"#, b','), ["open,x"]);
    }

    #[test]
    fn quoted_newlines_stay_in_the_record() {
        let t = table("h1,h2\r\n1,\"zwei\nZeilen\"\r\n3,4\r\n");
        assert_eq!(t.records(), 3);
        assert_eq!(t.cell(1, 1), "zwei\nZeilen");
        assert_eq!(t.cell(2, 0), "3");
        assert_eq!(t.cols, 2);
        assert_eq!(table("").records(), 0);
        assert_eq!(table("a\n\n").records(), 2, "an empty line is a record");
    }

    #[test]
    fn delimiter_detection() {
        assert_eq!(detect_delimiter("a;b;c\n1;2,5;3\n4;5;6\n", false), b';');
        assert_eq!(detect_delimiter("a,b,c\n1,2,3\n", false), b',');
        assert_eq!(detect_delimiter("a\tb\n1\t2\n", false), b'\t');
        assert_eq!(detect_delimiter("a|b|c\n1|2|3\n", false), b'|');
        // A comma inside quotes does not count.
        assert_eq!(detect_delimiter("\"x,y\";b\n\"1,2\";3\n", false), b';');
        assert_eq!(detect_delimiter("eins\nzwei\n", true), b'\t');
        assert_eq!(
            detect_delimiter("a,b\n1,2\n", true),
            b',',
            "tsv that has no tabs"
        );
    }

    #[test]
    fn header_detection() {
        assert!(table("Name;Alter\nAnna;31\nBen;29\n").detected_header);
        assert!(!table("1;2\n3;4\n").detected_header);
        assert!(
            !table("Anna;31\nBen;29\n").detected_header,
            "a number in the first row"
        );
        assert!(table("Stadt,Land\nBerlin,DE\nWien,AT\n").detected_header);
        assert!(!table("x,x\nx,x\n").detected_header);
    }

    #[test]
    fn numbers() {
        assert_eq!(number(" 12 "), Some(12.0));
        assert_eq!(number("-1.5"), Some(-1.5));
        assert_eq!(number("2,5"), Some(2.5));
        assert_eq!(number("50 %"), Some(50.0));
        assert_eq!(number("1e3"), Some(1000.0));
        assert_eq!(number("1,234,5"), None);
        assert_eq!(number("abc"), None);
        assert_eq!(number("inf"), None);
        assert_eq!(number(""), None);
    }

    #[test]
    fn sorting_numeric_natural_and_stable() {
        let t = table("n;v\na10;10\na2;9\nA1;10\n;x\nb;2,5\n");
        assert!(t.detected_header);
        let names =
            |rows: &[u32]| -> Vec<String> { rows.iter().map(|&i| t.cell(i as usize, 0)).collect() };
        assert_eq!(
            names(&sort_rows(&t, true, None, false)),
            ["a10", "a2", "A1", "", "b"]
        );
        assert_eq!(
            names(&sort_rows(&t, true, Some(0), false)),
            ["A1", "a2", "a10", "b", ""],
            "natural, without case, empty last"
        );
        assert_eq!(
            names(&sort_rows(&t, true, Some(0), true)),
            ["b", "a10", "a2", "A1", ""],
            "descending keeps empty cells last"
        );
        // Numbers numerically and before text; equal values keep the file order.
        assert_eq!(
            names(&sort_rows(&t, true, Some(1), false)),
            ["b", "a2", "a10", "A1", ""]
        );
        // Without header the first record is data.
        assert_eq!(sort_rows(&t, false, None, false).len(), 6);
    }

    #[test]
    fn filtering_over_all_cells() {
        let t = table("a,b\n\"x,Treffer\",1\nnein,2\n3,TREFFER\n");
        let all = sort_rows(&t, true, None, false);
        assert_eq!(filter_rows(&t, &all, "treffer"), [1, 3]);
        assert_eq!(filter_rows(&t, &all, "  "), all);
        assert_eq!(filter_rows(&t, &all, "x,t"), [1], "inside a quoted field");
        assert!(
            filter_rows(&t, &all, "\"").is_empty(),
            "quotes are not cell text"
        );
    }

    #[test]
    fn a_million_rows_parse_and_sort_quickly() {
        let mut s = String::from("id;name;wert\n");
        for i in 0..1_000_000u32 {
            s.push_str(&format!(
                "{i};name{};{}\n",
                i % 977,
                (u64::from(i) * 7919) % 100_000
            ));
        }
        let start = std::time::Instant::now();
        let t = Table::parse(Arc::from(s), None, false);
        assert_eq!(t.records(), 1_000_001);
        assert!(t.detected_header);
        let sorted = sort_rows(&t, true, Some(2), false);
        assert_eq!(sorted.len(), 1_000_000);
        let filtered = filter_rows(&t, &sorted, "name976");
        assert!(!filtered.is_empty());
        // Generous: debug builds on a busy machine.
        assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    }
}
