//! The lines of a log in memory (no drawing, no I/O): a window of consecutive lines of the
//! file that grows at the end (following) and towards the top (loading on demand), bounded to
//! [`MAX_LINES`]; levels, filter hits, the shown lines, line numbers.
//!
//! Every line has a sequence number (`seq`) that stays the same while it is in memory: lines
//! loaded above get smaller ones, appended lines bigger ones. Scroll position, selection and
//! search refer to lines by `seq`.
//!
//! A *generation* is one file behind the path: truncation or rotation starts a new one (with a
//! marker line); byte offsets of older generations are not valid any more, so only the current
//! generation loads more lines.

use std::collections::VecDeque;
use std::sync::Arc;

use tangram_i18n::{Text, t};

use tangram_config::LogLevel;
use tangram_proto::pipe::{Channel, StreamEnd};

use super::filter::{self, Filter, SLOTS};
use super::rules::RuleSet;

/// Lines read when the log opens (from the end of the file).
pub(crate) const INITIAL_LINES: usize = 10_000;
/// At most this many bytes when the log opens (very long lines), and per chunk while following.
pub(crate) const INITIAL_BYTES: u64 = 4 << 20;
/// Bytes read per step when loading above or below.
pub(crate) const PAGE_BYTES: u64 = 1 << 20;
/// Most lines in memory; older ones are dropped and read again when needed.
pub(crate) const MAX_LINES: usize = 200_000;
/// Longer lines are cut (for drawing and memory; the file is not changed).
pub(crate) const MAX_LINE_BYTES: usize = 16 * 1024;
/// Up to this many lines the filter runs in the UI thread; more go to a worker thread.
pub(crate) const SYNC_FILTER_LINES: usize = 20_000;

/// Why a marker line is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Marker {
    Truncated,
    Rotated,
    /// An output stream ended (end of the input, exit code, signal, connection lost).
    StreamEnd(StreamEnd),
    /// Lines of an output stream left out: the view was not drawn while too much came.
    StreamSkipped(u64),
    /// An output stream from before a restart: nothing comes any more.
    StreamGone,
}

impl Marker {
    pub fn text(self) -> Text {
        match self {
            Self::Truncated => t::log::marker_truncated(),
            Self::Rotated => t::log::marker_rotated(),
            Self::StreamEnd(StreamEnd::Eof) => t::log::marker_stream_eof(),
            Self::StreamEnd(StreamEnd::Exit(code)) => {
                t::log::marker_stream_exit(Text::data(code.to_string()))
            }
            Self::StreamEnd(StreamEnd::Signal(s)) => {
                t::log::marker_stream_signal(Text::data(s.to_string()))
            }
            Self::StreamEnd(StreamEnd::Lost) => t::log::marker_stream_lost(),
            Self::StreamSkipped(n) => t::log::marker_stream_skipped(super::paint::group(n)),
            Self::StreamGone => t::log::marker_stream_gone(),
        }
    }
}

/// Lets the font fallback see the unusual characters of new lines (`fontfallback.rs`).
fn note_fonts(lines: &[NewLine]) {
    for l in lines {
        crate::fontfallback::note_text(&l.text);
    }
}

/// A line as read (worker thread): text cut to [`MAX_LINE_BYTES`], its level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewLine {
    pub text: Arc<str>,
    pub level: Option<LogLevel>,
    /// Byte range in the file (with the line break).
    pub start: u64,
    pub end: u64,
    /// Ends with a line break (the last line of a growing file may not yet).
    pub complete: bool,
    /// Output channel of a stream line (`None`: a file).
    pub channel: Option<Channel>,
}

/// A line in memory.
#[derive(Debug, Clone)]
pub(crate) struct Line {
    pub text: Arc<str>,
    pub marker: Option<Marker>,
    /// Level by the line's own text only (nothing is inherited from the line above).
    pub level: Option<LogLevel>,
    pub generation: u32,
    pub start: u64,
    pub end: u64,
    pub complete: bool,
    pub channel: Option<Channel>,
    /// Index in its generation relative to the generation's base (see `LogLines::number`).
    num: i64,
    /// Passes the filter (without context).
    pub hit: bool,
    /// Filter generation `hit` was computed with.
    hit_gen: u32,
}

/// Cuts `s` to [`MAX_LINE_BYTES`] (on a character boundary) with an ellipsis.
fn cut(s: &str) -> Arc<str> {
    if s.len() <= MAX_LINE_BYTES {
        return Arc::from(s);
    }
    let mut i = MAX_LINE_BYTES;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    Arc::from(format!("{} …", &s[..i]))
}

/// Splits text read from file offset `start` into lines with their levels.
///
/// - `partial_first`: the text starts inside a line; the piece before the first line break
///   is dropped (unless there is no line break at all: then the whole text is one line).
/// - `drop_open_tail`: a last piece without line break is dropped (it comes with the next
///   read), unless it is the only piece.
#[cfg(test)]
pub(crate) fn read_lines(
    text: &str,
    start: u64,
    partial_first: bool,
    drop_open_tail: bool,
    rules: &RuleSet,
) -> Vec<NewLine> {
    read_lines_enc(text, start, partial_first, drop_open_tail, false, rules)
}

/// Like [`read_lines`]; `wide` tells that the file is UTF-16, so that offsets advance by two file
/// bytes per UTF-16 unit of the text instead of its UTF-8 length.
pub(crate) fn read_lines_enc(
    text: &str,
    start: u64,
    partial_first: bool,
    drop_open_tail: bool,
    wide: bool,
    rules: &RuleSet,
) -> Vec<NewLine> {
    // Length of `s` in the file.
    let flen = |s: &str| -> u64 {
        if wide {
            2 * s.encode_utf16().count() as u64
        } else {
            s.len() as u64
        }
    };
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut at = 0usize;
    let mut pos = start;
    if partial_first {
        match memchr_nl(bytes, 0) {
            Some(i) => {
                at = i + 1;
                pos += flen(&text[..at]);
            }
            None => {
                return vec![make_line(text, start, start + flen(text), true, rules)];
            }
        }
    }
    while at < bytes.len() {
        let (end, complete) = match memchr_nl(bytes, at) {
            Some(i) => (i + 1, true),
            None => (bytes.len(), false),
        };
        if !complete && drop_open_tail && !out.is_empty() {
            break;
        }
        let body = &text[at..end];
        let next = pos + flen(body);
        out.push(make_line(
            body,
            pos,
            next,
            complete || drop_open_tail,
            rules,
        ));
        pos = next;
        at = end;
    }
    out
}

fn memchr_nl(b: &[u8], from: usize) -> Option<usize> {
    b[from..].iter().position(|&c| c == b'\n').map(|i| i + from)
}

fn make_line(body: &str, start: u64, end: u64, complete: bool, rules: &RuleSet) -> NewLine {
    // The byte order mark at the very start of a file is not text.
    let body = if start == 0 {
        body.strip_prefix('\u{FEFF}').unwrap_or(body)
    } else {
        body
    };
    let t = body.strip_suffix('\n').unwrap_or(body);
    let t = t.strip_suffix('\r').unwrap_or(t);
    let text = cut(t);
    NewLine {
        level: rules.own_level(&text),
        text,
        start,
        end,
        complete,
        channel: None,
    }
}

/// A line of an output stream: `index` is its place in the stream (both channels counted), its
/// text cut to [`MAX_LINE_BYTES`].
pub(crate) fn stream_line(text: &str, index: u64, channel: Channel, rules: &RuleSet) -> NewLine {
    let text = cut(text);
    NewLine {
        level: rules.own_level(&text),
        text,
        start: index,
        end: index + 1,
        complete: true,
        channel: Some(channel),
    }
}

/// A line in a [`Snapshot`]: text, level, marker, output channel.
pub(crate) type SnapLine = (Arc<str>, Option<LogLevel>, bool, Option<Channel>);

/// Copy of the lines for a worker thread (filter or rules changed).
pub(crate) struct Snapshot {
    pub first_seq: i64,
    pub lines: Vec<SnapLine>,
}

/// Result of recomputing a snapshot: level and hit per line.
pub(crate) struct Recomputed {
    pub first_seq: i64,
    pub filter_gen: u32,
    pub lines: Vec<(Option<LogLevel>, bool)>,
}

/// Recomputes levels (with new rules, if given) and filter hits of a snapshot (worker thread).
pub(crate) fn recompute(
    snap: Snapshot,
    rules: Option<&RuleSet>,
    filter: &Filter,
    filter_gen: u32,
) -> Recomputed {
    let lines = snap
        .lines
        .iter()
        .map(|(text, level, marker, channel)| {
            if *marker {
                return (None, true);
            }
            let level = match rules {
                Some(r) => r.own_level(text),
                None => *level,
            };
            (level, filter.passes(text, level, *channel, false))
        })
        .collect();
    Recomputed {
        first_seq: snap.first_seq,
        filter_gen,
        lines,
    }
}

/// The window of lines in memory.
pub(crate) struct LogLines {
    lines: VecDeque<Line>,
    first_seq: i64,
    /// Current generation (the file followed now).
    pub generation: u32,
    /// Per generation: line number (0-based) of relative index 0, once known.
    bases: Vec<Option<i64>>,
    /// The window does not reach the end of the current generation (lines below were
    /// dropped or not appended).
    pub bottom_cut: bool,
    /// End of the data seen by following (current generation).
    pub follow_end: u64,
    counts: [usize; SLOTS],
    filter: Arc<Filter>,
    filter_gen: u32,
    visible: Option<Vec<i64>>,
    dirty: bool,
    /// Memory bound ([`MAX_LINES`]; smaller in tests).
    max_lines: usize,
    /// Output stream: the line number is the line's `start` (its index in the stream), so that
    /// markers and left-out lines do not change the numbers.
    numbered_by_start: bool,
}

impl Default for LogLines {
    fn default() -> Self {
        Self::new()
    }
}

impl LogLines {
    pub fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            first_seq: 0,
            generation: 0,
            bases: vec![None],
            bottom_cut: false,
            follow_end: 0,
            counts: [0; SLOTS],
            filter: Arc::new(Filter::default()),
            filter_gen: 0,
            visible: None,
            dirty: false,
            max_lines: MAX_LINES,
            numbered_by_start: false,
        }
    }

    /// The window of an output stream: lines numbered by their index in the stream (`start`),
    /// line 1 is index 0.
    pub fn for_stream() -> Self {
        let mut l = Self {
            numbered_by_start: true,
            ..Self::new()
        };
        l.reset(Vec::new(), 0);
        l
    }

    /// A window with another memory bound (tests).
    #[cfg(test)]
    pub fn with_max(max_lines: usize) -> Self {
        Self {
            max_lines,
            ..Self::new()
        }
    }

    // ----- access ---------------------------------------------------------------------------

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn first_seq(&self) -> i64 {
        self.first_seq
    }

    /// Sequence number after the last line.
    pub fn end_seq(&self) -> i64 {
        self.first_seq + self.lines.len() as i64
    }

    pub fn get(&self, seq: i64) -> Option<&Line> {
        let i = seq.checked_sub(self.first_seq)?;
        usize::try_from(i).ok().and_then(|i| self.lines.get(i))
    }

    /// Line number in the file (1-based), once known.
    pub fn number(&self, l: &Line) -> Option<u64> {
        if l.marker.is_some() {
            return None;
        }
        let base = self.bases.get(l.generation as usize).copied().flatten()?;
        u64::try_from(base + l.num + 1).ok()
    }

    /// Sets the line number of the first line of the window (counted in a worker thread).
    /// `first_start`: its byte offset when counting started (ignored if the window changed).
    pub fn set_first_number(&mut self, generation: u32, first_start: u64, lines_before: u64) {
        let Some(anchor) = self
            .lines
            .iter()
            .find(|l| l.generation == generation && l.marker.is_none() && l.start == first_start)
        else {
            return;
        };
        let base = lines_before as i64 - anchor.num;
        if let Some(b) = self.bases.get_mut(generation as usize) {
            *b = Some(base);
        }
    }

    /// Lines per level slot (lines in memory).
    pub fn counts(&self) -> [usize; SLOTS] {
        self.counts
    }

    pub fn filter(&self) -> &Arc<Filter> {
        &self.filter
    }

    pub fn filter_gen(&self) -> u32 {
        self.filter_gen
    }

    // ----- shown lines ----------------------------------------------------------------------

    /// Rebuilds the list of shown lines if lines or hits changed.
    pub fn refresh(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if !self.filter.is_active() {
            self.visible = None;
            return;
        }
        let hits: Vec<bool> = self.lines.iter().map(|l| l.hit).collect();
        let first = self.first_seq;
        self.visible = Some(
            filter::visible(&hits, self.filter.context)
                .into_iter()
                .map(|i| first + i as i64)
                .collect(),
        );
    }

    /// Number of shown lines.
    pub fn shown_len(&self) -> usize {
        self.visible.as_ref().map_or(self.lines.len(), Vec::len)
    }

    /// Sequence number of the `i`-th shown line.
    pub fn shown(&self, i: usize) -> Option<i64> {
        match &self.visible {
            None => (i < self.lines.len()).then(|| self.first_seq + i as i64),
            Some(v) => v.get(i).copied(),
        }
    }

    /// Index of the first shown line at or after `seq`.
    pub fn shown_index(&self, seq: i64) -> usize {
        match &self.visible {
            None => usize::try_from(seq - self.first_seq)
                .unwrap_or(0)
                .min(self.lines.len()),
            Some(v) => v.partition_point(|s| *s < seq),
        }
    }

    // ----- loading --------------------------------------------------------------------------

    fn slot_add(&mut self, l: &Line, delta: isize) {
        if l.marker.is_none() {
            let c = &mut self.counts[filter::slot(l.level)];
            *c = c.saturating_add_signed(delta);
        }
    }

    fn line_from(&self, nl: NewLine, generation: u32, num: i64) -> Line {
        let level = nl.level;
        let hit = self.filter.passes(&nl.text, level, nl.channel, false);
        Line {
            text: nl.text,
            marker: None,
            level,
            generation,
            start: nl.start,
            end: nl.end,
            complete: nl.complete,
            channel: nl.channel,
            num,
            hit,
            hit_gen: self.filter_gen,
        }
    }

    /// Replaces everything with the lines read from the end of the current generation
    /// (opening, or "to the end" after lines below were dropped).
    pub fn reset(&mut self, lines: Vec<NewLine>, end: u64) {
        note_fonts(&lines);
        self.first_seq = self.end_seq() + 1;
        self.lines.clear();
        self.counts = [0; SLOTS];
        let base = match lines.first() {
            Some(l) if l.start == 0 => Some(0),
            None if end == 0 => Some(0),
            _ => None,
        };
        let generation = self.generation;
        if let Some(b) = self.bases.get_mut(generation as usize) {
            *b = base;
        }
        for (i, nl) in lines.into_iter().enumerate() {
            let line = self.line_from(nl, generation, i as i64);
            self.slot_add(&line, 1);
            self.lines.push_back(line);
        }
        self.bottom_cut = false;
        self.follow_end = end;
        self.dirty = true;
    }

    /// End offset of the window in the current generation (where appended data continues).
    fn window_end(&self) -> u64 {
        match self.lines.back() {
            Some(l) if l.generation == self.generation && l.marker.is_none() => l.end,
            _ => 0,
        }
    }

    /// New data at the end of the current generation (following). Lines already in the
    /// window are skipped; an open last line is continued. `keep`: a line the user looks at
    /// (paused); if the memory bound would drop it, the new lines are not kept instead.
    /// Returns the number of new complete lines (also when they were not kept).
    pub fn append(&mut self, lines: Vec<NewLine>, rules: &RuleSet, keep: Option<i64>) -> usize {
        note_fonts(&lines);
        let new_complete = lines.iter().filter(|l| l.complete).count();
        if let Some(e) = lines.last().map(|l| l.end) {
            self.follow_end = self.follow_end.max(e);
        }
        if self.bottom_cut {
            return new_complete;
        }
        let win_end = self.window_end();
        let generation = self.generation;
        let before = self.lines.len();
        for nl in lines {
            let open_last = self
                .lines
                .back()
                .is_some_and(|l| l.generation == generation && l.marker.is_none() && !l.complete);
            if open_last && self.lines.back().is_some_and(|l| l.end == nl.start) {
                // Continue the open line.
                let Some(mut last) = self.lines.pop_back() else {
                    continue;
                };
                self.slot_add(&last, -1);
                let joined = format!("{}{}", last.text, nl.text);
                last.text = cut(&joined);
                last.level = rules.own_level(&last.text);
                last.end = nl.end;
                last.complete = nl.complete;
                last.hit = self
                    .filter
                    .passes(&last.text, last.level, last.channel, false);
                last.hit_gen = self.filter_gen;
                self.slot_add(&last, 1);
                self.lines.push_back(last);
                continue;
            }
            if nl.start < win_end {
                continue;
            }
            let num = if self.numbered_by_start {
                i64::try_from(nl.start).unwrap_or(i64::MAX)
            } else {
                self.lines
                    .back()
                    .filter(|l| l.generation == generation && l.marker.is_none())
                    .map_or(0, |l| l.num + 1)
            };
            let line = self.line_from(nl, generation, num);
            self.slot_add(&line, 1);
            self.lines.push_back(line);
        }
        self.dirty = true;
        if self.lines.len() > self.max_lines {
            let excess = self.lines.len() - self.max_lines;
            if keep.is_some_and(|k| k < self.first_seq + excess as i64) {
                // The user looks at lines that would go: drop the new ones instead.
                let drop = excess.min(self.lines.len() - before);
                self.drop_bottom(drop);
            } else {
                self.drop_top(excess);
            }
        }
        new_complete
    }

    /// New data at the end was not kept (the view was not drawn for a while and too much
    /// came): the window does not reach the end any more; "to the end" reads it anew.
    pub fn skip(&mut self, end: u64) {
        self.follow_end = self.follow_end.max(end);
        self.bottom_cut = true;
    }

    fn drop_top(&mut self, n: usize) {
        for _ in 0..n {
            if let Some(l) = self.lines.pop_front() {
                self.slot_add(&l, -1);
                self.first_seq += 1;
            }
        }
        self.dirty = true;
    }

    fn drop_bottom(&mut self, n: usize) {
        for _ in 0..n {
            if let Some(l) = self.lines.pop_back() {
                self.slot_add(&l, -1);
                self.bottom_cut = true;
            }
        }
        self.dirty = true;
    }

    /// Byte range to read for loading above, if the window can grow upwards.
    pub fn above_range(&self) -> Option<(u32, u64, u64)> {
        let f = self.lines.front()?;
        (f.marker.is_none() && f.generation == self.generation && f.start > 0)
            .then(|| (f.generation, f.start.saturating_sub(PAGE_BYTES), f.start))
    }

    /// Lines read above the window (`to`: the offset they end at, from [`above_range`]).
    /// The memory bound drops lines at the bottom.
    pub fn prepend(&mut self, generation: u32, to: u64, lines: Vec<NewLine>) {
        note_fonts(&lines);
        let Some(first) = self.lines.front() else {
            return;
        };
        if first.generation != generation
            || generation != self.generation
            || first.start != to
            || first.marker.is_some()
        {
            return; // the window changed meanwhile
        }
        if lines.last().is_none_or(|l| l.end != to) {
            return;
        }
        let first_num = first.num;
        let n = lines.len();
        let mut new: Vec<Line> = Vec::with_capacity(n);
        for (i, nl) in lines.into_iter().enumerate() {
            let num = first_num - (n - i) as i64;
            let line = self.line_from(nl, generation, num);
            new.push(line);
        }
        for l in &new {
            self.slot_add(l, 1);
        }
        for l in new.into_iter().rev() {
            self.lines.push_front(l);
        }
        self.first_seq -= n as i64;
        self.dirty = true;
        if self.lines.len() > self.max_lines {
            let excess = self.lines.len() - self.max_lines;
            self.drop_bottom(excess);
        }
    }

    /// Offset to read on from for loading below, if lines below were dropped.
    pub fn below_from(&self) -> Option<(u32, u64)> {
        let l = self.lines.back()?;
        (self.bottom_cut && l.marker.is_none() && l.generation == self.generation)
            .then_some((l.generation, l.end))
    }

    /// Lines read below the window (from [`below_from`]). The memory bound drops lines at the
    /// top.
    pub fn extend_below(&mut self, generation: u32, from: u64, lines: Vec<NewLine>) {
        note_fonts(&lines);
        if self.below_from() != Some((generation, from)) {
            return;
        }
        if lines.first().is_some_and(|l| l.start != from) {
            return;
        }
        for nl in lines {
            let num = self.lines.back().map_or(0, |l| l.num + 1);
            let line = self.line_from(nl, generation, num);
            self.slot_add(&line, 1);
            self.lines.push_back(line);
        }
        if self.window_end() >= self.follow_end {
            self.bottom_cut = false;
        }
        self.dirty = true;
        if self.lines.len() > self.max_lines {
            let excess = self.lines.len() - self.max_lines;
            self.drop_top(excess);
        }
    }

    /// The file was truncated or replaced: a new generation starts (at offset 0) with a
    /// marker line.
    pub fn new_generation(&mut self, marker: Marker) {
        self.generation += 1;
        self.bases.push(Some(0));
        self.follow_end = 0;
        if self.bottom_cut {
            // The window does not reach the end; "to the end" reads the new file.
            return;
        }
        let line = Line {
            text: Arc::from(marker.text().resolve()),
            marker: Some(marker),
            level: None,
            generation: self.generation,
            start: 0,
            end: 0,
            complete: true,
            channel: None,
            num: -1,
            hit: true,
            hit_gen: self.filter_gen,
        };
        self.lines.push_back(line);
        self.dirty = true;
        if self.lines.len() > self.max_lines {
            self.drop_top(1);
        }
    }

    /// A marker line at the end of the current generation (an output stream ended, lines were
    /// left out).
    pub fn push_marker(&mut self, marker: Marker) {
        let line = Line {
            text: Arc::from(marker.text().resolve()),
            marker: Some(marker),
            level: None,
            generation: self.generation,
            start: 0,
            end: 0,
            complete: true,
            channel: None,
            num: -1,
            hit: true,
            hit_gen: self.filter_gen,
        };
        self.lines.push_back(line);
        self.dirty = true;
        if self.lines.len() > self.max_lines {
            self.drop_top(1);
        }
    }

    // ----- filter and rules -----------------------------------------------------------------

    /// A new filter. Small windows are filtered at once (returns `None`); for big ones the
    /// caller runs [`recompute`] on the returned snapshot in a worker thread and hands the
    /// result to [`apply`](Self::apply). Until then the old hits stay.
    pub fn set_filter(&mut self, filter: Filter) -> Option<Snapshot> {
        self.filter = Arc::new(filter);
        self.filter_gen += 1;
        self.dirty = true;
        if self.lines.len() <= SYNC_FILTER_LINES {
            let f = self.filter.clone();
            let g = self.filter_gen;
            for l in &mut self.lines {
                l.hit = f.passes(&l.text, l.level, l.channel, l.marker.is_some());
                l.hit_gen = g;
            }
            self.dirty = true;
            return None;
        }
        Some(self.snapshot())
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            first_seq: self.first_seq,
            lines: self
                .lines
                .iter()
                .map(|l| (l.text.clone(), l.level, l.marker.is_some(), l.channel))
                .collect(),
        }
    }

    /// New rules (small windows at once, like [`set_filter`](Self::set_filter)).
    pub fn set_rules(&mut self, rules: &RuleSet) -> Option<Snapshot> {
        if self.lines.len() <= SYNC_FILTER_LINES {
            let r = recompute(
                self.snapshot(),
                Some(rules),
                &self.filter.clone(),
                self.filter_gen,
            );
            self.apply(r, rules);
            return None;
        }
        Some(self.snapshot())
    }

    /// Takes a result of [`recompute`]; lines that came later are computed here.
    pub fn apply(&mut self, r: Recomputed, rules: &RuleSet) {
        if r.filter_gen != self.filter_gen {
            return; // an even newer filter is on its way
        }
        let first = self.first_seq;
        for (k, (level, hit)) in r.lines.into_iter().enumerate() {
            let seq = r.first_seq + k as i64;
            let Ok(i) = usize::try_from(seq - first) else {
                continue;
            };
            let Some(l) = self.lines.get(i) else { break };
            if l.marker.is_some() {
                continue;
            }
            let mut l = l.clone();
            self.slot_add(&l, -1);
            l.level = level;
            l.hit = hit;
            l.hit_gen = r.filter_gen;
            self.slot_add(&l, 1);
            self.lines[i] = l;
        }
        // Lines not in the snapshot.
        let f = self.filter.clone();
        let g = self.filter_gen;
        let mut counts = [0usize; SLOTS];
        for l in &mut self.lines {
            if l.marker.is_some() {
                l.hit = true;
                continue;
            }
            if l.hit_gen != g {
                l.level = rules.own_level(&l.text);
                l.hit = f.passes(&l.text, l.level, l.channel, false);
                l.hit_gen = g;
            }
            counts[filter::slot(l.level)] += 1;
        }
        self.counts = counts;
        self.dirty = true;
    }

    /// Texts of all shown lines, one per line (`\n` after each), without the markers: what
    /// "Speichern unter" writes (switched-off channels and the filter as shown).
    pub fn shown_text(&self) -> String {
        let mut out = String::new();
        let mut i = 0;
        while let Some(seq) = self.shown(i) {
            if let Some(l) = self.get(seq).filter(|l| l.marker.is_none()) {
                out.push_str(&l.text);
                out.push('\n');
            }
            i += 1;
        }
        out
    }

    /// Texts of the shown lines between two sequence numbers (inclusive), for copying.
    pub fn text_between(&self, a: i64, b: i64) -> String {
        let (a, b) = (a.min(b), a.max(b));
        let from = self.shown_index(a);
        let mut out = String::new();
        let mut i = from;
        while let Some(seq) = self.shown(i) {
            if seq > b {
                break;
            }
            if let Some(l) = self.get(seq) {
                out.push_str(&l.text);
                out.push('\n');
            }
            i += 1;
        }
        out
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
