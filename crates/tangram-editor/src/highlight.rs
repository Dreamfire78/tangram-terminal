//! Syntax highlighting with syntect on a background thread, incremental.
//!
//! The UI asks for the visible lines ([`Highlighter::request`]); a worker thread per editor parses
//! from the nearest parser checkpoint (the parser state at every `STRIDE`-th line), colours the
//! wanted lines and sends them back. An edit drops the checkpoints after the edited line; lines
//! already coloured stay visible (marked stale, shifted by the inserted/removed lines) until the
//! fresh colours arrive, so typing does not flicker. Lines without colours are drawn plain.
//!
//! The syntax definitions are loaded once per process, on the worker thread (the UI never
//! waits for them).

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, OnceLock};

use eframe::egui::{self, Color32, ViewportId};
use ropey::Rope;
use syntect::highlighting::{
    FontStyle, HighlightState, Highlighter as SynHighlighter, RangedHighlightIterator, Theme,
    ThemeSet,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

/// Lines between parser checkpoints.
const STRIDE: usize = 32;
/// Longer lines are not parsed (shown plain; the parser state is carried over unchanged).
pub const MAX_LINE_BYTES: usize = 8 * 1024;
/// Cached lines kept around the visible ones.
const CACHE_MARGIN: usize = 1000;
const DARK_THEME: &str = "base16-ocean.dark";
const LIGHT_THEME: &str = "InspiredGitHub";

/// Which syntax to use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntaxChoice {
    /// No highlighting.
    Plain,
    /// Detect from the file name / extension, then from the first line (shebang, modeline).
    Detect {
        /// File name or path; its extension is looked at first.
        path: PathBuf,
        /// First line of the text, for shebang and modeline detection.
        first_line: String,
    },
    /// By syntax name (e.g. "Rust"), as listed by [`syntax_names`].
    Name(String),
}

struct Syntaxes {
    default: SyntaxSet,
    custom: SyntaxSet,
    dark: Theme,
    light: Theme,
}

static SYNTAXES: OnceLock<Option<Syntaxes>> = OnceLock::new();

/// The syntax definitions (loaded on first use, which takes some tens of milliseconds).
fn syntaxes() -> Option<&'static Syntaxes> {
    SYNTAXES
        .get_or_init(|| {
            let custom: SyntaxSet = syntect::dumps::from_uncompressed_data(include_bytes!(
                concat!(env!("OUT_DIR"), "/custom-syntaxes.bin")
            ))
            .ok()?;
            let mut themes = ThemeSet::load_defaults();
            let dark = themes.themes.remove(DARK_THEME)?;
            let light = themes.themes.remove(LIGHT_THEME)?;
            Some(Syntaxes {
                default: SyntaxSet::load_defaults_newlines(),
                custom,
                dark,
                light,
            })
        })
        .as_ref()
}

/// Names of all syntaxes, sorted (for a language picker). Loads the definitions if needed.
pub fn syntax_names() -> Vec<String> {
    let Some(s) = syntaxes() else {
        return Vec::new();
    };
    let mut names: Vec<String> = s
        .custom
        .syntaxes()
        .iter()
        .chain(s.default.syntaxes())
        .map(|x| x.name.clone())
        .filter(|n| n != "Plain Text")
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

impl Syntaxes {
    fn resolve(&self, choice: &SyntaxChoice) -> Option<(&SyntaxReference, &SyntaxSet)> {
        let sets = [&self.custom, &self.default];
        match choice {
            SyntaxChoice::Plain => None,
            SyntaxChoice::Name(name) => sets.into_iter().find_map(|set| {
                set.find_syntax_by_name(name)
                    .or_else(|| {
                        set.syntaxes()
                            .iter()
                            .find(|s| s.name.eq_ignore_ascii_case(name))
                    })
                    .map(|s| (s, set))
            }),
            SyntaxChoice::Detect { path, first_line } => sets.into_iter().find_map(|set| {
                detect_in(set, path, first_line)
                    .filter(|s| s.name != "Plain Text")
                    .map(|s| (s, set))
            }),
        }
    }

    fn theme(&self, dark: bool) -> &Theme {
        if dark { &self.dark } else { &self.light }
    }
}

fn detect_in<'a>(set: &'a SyntaxSet, path: &Path, first_line: &str) -> Option<&'a SyntaxReference> {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    [ext.as_str(), file_name]
        .into_iter()
        .filter(|s| !s.is_empty())
        .find_map(|s| set.find_syntax_by_extension(s))
        .or_else(|| set.find_syntax_by_first_line(first_line))
}

/// A coloured byte range of one line of a [`highlight_snippet`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetSpan {
    /// Byte range inside the line text.
    pub range: Range<usize>,
    /// Text colour of the range.
    pub color: Color32,
    /// Whether the range is shown in italics.
    pub italic: bool,
}

/// Colours of a short piece of code (e.g. a Markdown code block), synchronously: one list per
/// line (byte ranges into the line without its `\n`; text outside the spans uses the normal
/// text colour). `language` is a name or file extension (`rust`, `rs`, `py`, `sh`, ...).
/// `None` if the language is unknown or the definitions could not be loaded. The first call
/// loads the definitions (some tens of milliseconds): call it on a worker thread.
pub fn highlight_snippet(language: &str, text: &str, dark: bool) -> Option<Vec<Vec<SnippetSpan>>> {
    let s = syntaxes()?;
    let token = language.trim();
    if token.is_empty() {
        return None;
    }
    let (syntax, set) = [&s.custom, &s.default].into_iter().find_map(|set| {
        set.find_syntax_by_token(token)
            .or_else(|| set.find_syntax_by_extension(&token.to_ascii_lowercase()))
            .filter(|x| x.name != "Plain Text")
            .map(|x| (x, set))
    })?;
    let theme = s.theme(dark);
    let highlighter = SynHighlighter::new(theme);
    let default_fg = theme.settings.foreground;
    let mut ps = ParseState::new(syntax);
    let mut hs = HighlightState::new(&highlighter, ScopeStack::new());
    let mut out = Vec::new();
    for line in text.split('\n') {
        let with_nl = format!("{line}\n");
        let spans = if with_nl.len() > MAX_LINE_BYTES {
            Vec::new()
        } else {
            match ps.parse_line(&with_nl, set) {
                Ok(ops) => to_spans(
                    RangedHighlightIterator::new(&mut hs, &ops, &with_nl, &highlighter)
                        .map(|(style, _, range)| (style, range)),
                    default_fg,
                    line.len(),
                ),
                Err(_) => Vec::new(),
            }
        };
        out.push(
            spans
                .into_iter()
                .map(|sp| SnippetSpan {
                    range: sp.range,
                    color: sp.color,
                    italic: sp.italic,
                })
                .collect(),
        );
    }
    Some(out)
}

/// A coloured byte range of a line. Text outside the spans uses the editor's text colour.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Span {
    pub range: Range<usize>,
    pub color: Color32,
    pub italic: bool,
}

pub(crate) type LineSpans = Arc<[Span]>;

#[derive(Debug)]
struct Config {
    id: u64,
    choice: SyntaxChoice,
    dark: bool,
}

struct Job {
    generation: u64,
    config: Arc<Config>,
    rope: Rope,
    /// First line changed since the previous job (`usize::MAX`: none).
    invalid_from: usize,
    want: Range<usize>,
    repaint: ViewportId,
}

enum Reply {
    Syntax {
        config: u64,
        name: Option<String>,
    },
    Lines {
        generation: u64,
        start: usize,
        lines: Vec<LineSpans>,
    },
}

struct Cached {
    spans: LineSpans,
    fresh: bool,
}

/// UI side of the highlighter of one editor.
pub(crate) struct Highlighter {
    worker: Option<(Sender<Job>, Receiver<Reply>)>,
    config: Arc<Config>,
    generation: u64,
    dirty_from: usize,
    cache: BTreeMap<usize, Cached>,
    last_request: Option<(u64, Range<usize>)>,
    /// Resolved syntax name (`None` = plain text or not resolved yet).
    name: Option<String>,
    resolved: bool,
}

impl Highlighter {
    pub fn new() -> Self {
        Self {
            worker: None,
            config: Arc::new(Config {
                id: 0,
                choice: SyntaxChoice::Plain,
                dark: true,
            }),
            generation: 0,
            dirty_from: 0,
            cache: BTreeMap::new(),
            last_request: None,
            name: None,
            resolved: true,
        }
    }

    fn reconfigure(&mut self, choice: SyntaxChoice, dark: bool) {
        if self.config.choice == choice && self.config.dark == dark {
            return;
        }
        self.resolved = choice == SyntaxChoice::Plain;
        if self.resolved {
            self.name = None;
        }
        self.config = Arc::new(Config {
            id: self.config.id + 1,
            choice,
            dark,
        });
        self.generation += 1;
        self.cache.clear();
        self.last_request = None;
    }

    pub fn set_syntax(&mut self, choice: SyntaxChoice) {
        let dark = self.config.dark;
        self.reconfigure(choice, dark);
    }

    pub fn set_dark(&mut self, dark: bool) {
        let choice = self.config.choice.clone();
        self.reconfigure(choice, dark);
    }

    pub fn choice(&self) -> &SyntaxChoice {
        &self.config.choice
    }

    /// Resolved syntax name; `None` for plain text. `resolved` is false while the worker has not
    /// reported yet.
    pub fn name(&self) -> (Option<&str>, bool) {
        (self.name.as_deref(), self.resolved)
    }

    /// The whole text was replaced.
    pub fn reset(&mut self) {
        self.generation += 1;
        self.dirty_from = 0;
        self.cache.clear();
        self.last_request = None;
    }

    /// Text changed from `first_line` on; `line_delta` lines were added (or removed).
    pub fn edited(&mut self, first_line: usize, line_delta: isize) {
        self.generation += 1;
        self.dirty_from = self.dirty_from.min(first_line);
        let after = self.cache.split_off(&first_line);
        for (line, mut c) in after {
            c.fresh = false;
            let moved = if line == first_line {
                Some(line)
            } else {
                line.checked_add_signed(line_delta)
                    .filter(|&l| l > first_line)
            };
            if let Some(l) = moved {
                self.cache.insert(l, c);
            }
        }
    }

    /// Spans for `line` (possibly stale); `None` = draw plain.
    pub fn spans(&self, line: usize) -> Option<&LineSpans> {
        self.cache.get(&line).map(|c| &c.spans)
    }

    /// Some of `lines` have no fresh colours yet.
    pub fn pending(&self, lines: Range<usize>) -> bool {
        !self.all_fresh(lines)
    }

    fn all_fresh(&self, lines: Range<usize>) -> bool {
        lines
            .into_iter()
            .all(|l| self.cache.get(&l).is_some_and(|c| c.fresh))
    }

    /// Takes replies from the worker.
    pub fn poll(&mut self) {
        let Some((_, rx)) = &self.worker else {
            return;
        };
        let mut replies = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(r) => replies.push(r),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    break;
                }
            }
        }
        for r in replies {
            match r {
                Reply::Syntax { config, name } if config == self.config.id => {
                    self.name = name;
                    self.resolved = true;
                }
                Reply::Lines {
                    generation,
                    start,
                    lines,
                } if generation == self.generation => {
                    for (i, spans) in lines.into_iter().enumerate() {
                        self.cache.insert(start + i, Cached { spans, fresh: true });
                    }
                }
                _ => {}
            }
        }
    }

    /// Asks for colours of `want` (the visible lines) unless they are fresh or already asked for.
    pub fn request(
        &mut self,
        ctx: &egui::Context,
        repaint: ViewportId,
        rope: &Rope,
        want: Range<usize>,
    ) {
        if self.config.choice == SyntaxChoice::Plain {
            return;
        }
        let n = rope.len_lines();
        let want = want.start.min(n)..want.end.min(n);
        if self.all_fresh(want.clone()) && self.dirty_from == usize::MAX {
            return;
        }
        let key = (self.generation, want.clone());
        if self.last_request.as_ref() == Some(&key) {
            return;
        }
        self.prune(&want);
        if self.worker.is_none() {
            self.worker = spawn(ctx.clone());
        }
        let Some((tx, _)) = &self.worker else {
            return;
        };
        let job = Job {
            generation: self.generation,
            config: Arc::clone(&self.config),
            rope: rope.clone(),
            invalid_from: self.dirty_from,
            want,
            repaint,
        };
        if tx.send(job).is_ok() {
            self.dirty_from = usize::MAX;
            self.last_request = Some(key);
        } else {
            self.worker = None;
        }
    }

    /// Drops cached lines far away from `visible`.
    fn prune(&mut self, visible: &Range<usize>) {
        if self.cache.len() <= 4 * CACHE_MARGIN {
            return;
        }
        let lo = visible.start.saturating_sub(CACHE_MARGIN);
        let hi = visible.end.saturating_add(CACHE_MARGIN);
        self.cache.retain(|&l, _| l >= lo && l < hi);
    }
}

fn spawn(ctx: egui::Context) -> Option<(Sender<Job>, Receiver<Reply>)> {
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let (reply_tx, reply_rx) = mpsc::channel::<Reply>();
    std::thread::Builder::new()
        .name("tangram-editor-highlight".into())
        .spawn(move || Worker::default().run(&job_rx, &reply_tx, &ctx))
        .ok()?;
    Some((job_tx, reply_rx))
}

fn repaint(ctx: &egui::Context, id: ViewportId) {
    ctx.request_repaint_of(id);
}

#[derive(Default)]
struct Worker {
    config: Option<u64>,
    syntax: Option<(&'static SyntaxReference, &'static SyntaxSet, &'static Theme)>,
    /// Parser state at the start of line `k * STRIDE`.
    checkpoints: Vec<(ParseState, ScopeStack)>,
}

enum Outcome {
    Done(Vec<LineSpans>),
    Interrupted(Job),
    Disconnected,
}

impl Worker {
    fn run(mut self, rx: &Receiver<Job>, tx: &Sender<Reply>, ctx: &egui::Context) {
        let mut next: Option<Job> = None;
        loop {
            let mut job = match next.take() {
                Some(j) => j,
                None => match rx.recv() {
                    Ok(j) => j,
                    Err(_) => return,
                },
            };
            loop {
                match rx.try_recv() {
                    Ok(j) => job = merge(job, j),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if self.config != Some(job.config.id) {
                self.configure(&job.config);
                let name = self.syntax.map(|(s, _, _)| s.name.clone());
                if tx
                    .send(Reply::Syntax {
                        config: job.config.id,
                        name,
                    })
                    .is_err()
                {
                    return;
                }
                repaint(ctx, job.repaint);
            }
            self.checkpoints.truncate(job.invalid_from / STRIDE + 1);
            match self.process(&job, rx) {
                Outcome::Done(lines) => {
                    let reply = Reply::Lines {
                        generation: job.generation,
                        start: job.want.start,
                        lines,
                    };
                    if tx.send(reply).is_err() {
                        return;
                    }
                    repaint(ctx, job.repaint);
                }
                Outcome::Interrupted(newer) => next = Some(merge(job, newer)),
                Outcome::Disconnected => return,
            }
        }
    }

    fn configure(&mut self, config: &Config) {
        self.config = Some(config.id);
        self.checkpoints.clear();
        self.syntax = syntaxes().and_then(|s| {
            s.resolve(&config.choice)
                .map(|(syn, set)| (syn, set, s.theme(config.dark)))
        });
    }

    fn process(&mut self, job: &Job, rx: &Receiver<Job>) -> Outcome {
        let rope = &job.rope;
        let n = rope.len_lines();
        let want = job.want.start.min(n)..job.want.end.min(n);
        let Some((syntax, set, theme)) = self.syntax else {
            return Outcome::Done(vec![LineSpans::from(Vec::new()); want.len()]);
        };
        let highlighter = SynHighlighter::new(theme);
        let default_fg = theme.settings.foreground;
        if self.checkpoints.is_empty() {
            self.checkpoints
                .push((ParseState::new(syntax), ScopeStack::new()));
        }
        let check = |rx: &Receiver<Job>| match rx.try_recv() {
            Ok(j) => Some(Outcome::Interrupted(j)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Outcome::Disconnected),
        };

        // Phase 1: extend the checkpoints up to the first wanted line (parse only).
        let target = want.start / STRIDE;
        while self.checkpoints.len() <= target {
            let k = self.checkpoints.len() - 1;
            let Some((mut ps, mut stack)) = self.checkpoints.last().cloned() else {
                break;
            };
            for l in k * STRIDE..((k + 1) * STRIDE).min(n) {
                let text = line_with_nl(rope, l);
                if text.len() > MAX_LINE_BYTES {
                    continue;
                }
                if let Ok(ops) = ps.parse_line(&text, set) {
                    for (_, op) in &ops {
                        let _ = stack.apply(op);
                    }
                }
            }
            self.checkpoints.push((ps, stack));
            if let Some(o) = check(rx) {
                return o;
            }
        }

        // Phase 2: from the checkpoint, colour through the wanted lines.
        let Some((mut ps, stack)) = self.checkpoints.get(target).cloned() else {
            return Outcome::Done(vec![LineSpans::from(Vec::new()); want.len()]);
        };
        let mut hs = HighlightState::new(&highlighter, stack);
        let mut out = Vec::with_capacity(want.len());
        for l in target * STRIDE..want.end {
            if l % STRIDE == 0 && l / STRIDE == self.checkpoints.len() {
                self.checkpoints.push((ps.clone(), hs.path.clone()));
            }
            let text = line_with_nl(rope, l);
            let spans: Vec<Span> = if text.len() > MAX_LINE_BYTES {
                Vec::new()
            } else {
                match ps.parse_line(&text, set) {
                    Ok(ops) => to_spans(
                        RangedHighlightIterator::new(&mut hs, &ops, &text, &highlighter)
                            .map(|(style, _, range)| (style, range)),
                        default_fg,
                        text.trim_end_matches('\n').len(),
                    ),
                    Err(_) => Vec::new(),
                }
            };
            if l >= want.start {
                out.push(LineSpans::from(spans));
            }
        }
        Outcome::Done(out)
    }
}

/// Newer job replaces the older one, keeping the earliest invalidated line.
fn merge(old: Job, new: Job) -> Job {
    Job {
        invalid_from: old.invalid_from.min(new.invalid_from),
        ..new
    }
}

/// Converts syntect styles to spans: drops the default text colour, merges neighbours with the
/// same look and cuts the line break.
fn to_spans(
    styles: impl Iterator<Item = (syntect::highlighting::Style, Range<usize>)>,
    default_fg: Option<syntect::highlighting::Color>,
    len: usize,
) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for (style, range) in styles {
        let range = range.start.min(len)..range.end.min(len);
        if range.is_empty() {
            continue;
        }
        let italic = style.font_style.contains(FontStyle::ITALIC);
        if Some(style.foreground) == default_fg && !italic {
            continue;
        }
        let color = color(style.foreground);
        if let Some(last) = out.last_mut()
            && last.range.end == range.start
            && last.color == color
            && last.italic == italic
        {
            last.range.end = range.end;
            continue;
        }
        out.push(Span {
            range,
            color,
            italic,
        });
    }
    out
}

fn color(c: syntect::highlighting::Color) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

/// Line `l` including a trailing '\n' (added for the last line), as the parser expects.
fn line_with_nl(rope: &Rope, l: usize) -> std::borrow::Cow<'_, str> {
    let line: std::borrow::Cow<'_, str> = rope.line(l).into();
    if line.ends_with('\n') {
        line
    } else {
        std::borrow::Cow::Owned(format!("{line}\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn detect(file: &str, first: &str) -> Option<String> {
        let s = syntaxes().unwrap();
        s.resolve(&SyntaxChoice::Detect {
            path: PathBuf::from(file),
            first_line: first.to_owned(),
        })
        .map(|(syn, _)| syn.name.clone())
    }

    #[test]
    fn required_languages_are_detected() {
        for (file, name) in [
            ("a.rs", "Rust"),
            ("Cargo.toml", "TOML"),
            ("a.json", "JSON"),
            ("README.md", "Markdown"),
            ("a.sh", "Bourne Again Shell (bash)"),
            ("a.ps1", "PowerShell"),
            ("a.psm1", "PowerShell"),
            ("a.yaml", "YAML"),
            ("a.yml", "YAML"),
            ("a.py", "Python"),
        ] {
            assert_eq!(detect(file, "").as_deref(), Some(name), "{file}");
        }
        assert_eq!(detect("x.log", "2026-01-01 INFO"), None);
        assert_eq!(
            detect("script", "#!/bin/bash").as_deref(),
            Some("Bourne Again Shell (bash)")
        );
        assert!(syntax_names().iter().any(|n| n == "Rust"));
        assert!(syntax_names().iter().any(|n| n == "PowerShell"));
    }

    /// Runs the editor-side protocol against a real worker until `lines` are fresh.
    fn wait_fresh(h: &mut Highlighter, ctx: &egui::Context, rope: &Rope, lines: Range<usize>) {
        let end = Instant::now() + Duration::from_secs(20);
        while h.pending(lines.clone()) {
            assert!(Instant::now() < end, "highlighter timed out");
            h.request(ctx, ViewportId::ROOT, rope, lines.clone());
            std::thread::sleep(Duration::from_millis(2));
            h.poll();
        }
    }

    fn colored_text(h: &Highlighter, rope: &Rope, line: usize) -> Vec<(String, Color32)> {
        let text = crate::motion::line_text(rope, line).into_owned();
        h.spans(line)
            .map(|s| {
                s.iter()
                    .map(|sp| (text[sp.range.clone()].to_owned(), sp.color))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn worker_colours_wanted_lines_and_follows_edits() {
        let ctx = egui::Context::default();
        let mut src = String::new();
        for i in 0..200 {
            src.push_str(&format!("fn f{i}() {{ let s = \"text\"; }}\n"));
        }
        let mut rope = Rope::from_str(&src);
        let mut h = Highlighter::new();
        h.set_syntax(SyntaxChoice::Name("Rust".into()));
        wait_fresh(&mut h, &ctx, &rope, 150..160);
        assert_eq!(h.name(), (Some("Rust"), true));
        let spans = colored_text(&h, &rope, 155);
        assert!(spans.iter().any(|(t, _)| t == "fn"), "{spans:?}");
        assert!(spans.iter().any(|(t, _)| t.contains("text")), "{spans:?}");
        // Same colour for the same token on different lines (checkpoints are consistent).
        let a = colored_text(&h, &rope, 150);
        let b = colored_text(&h, &rope, 159);
        assert_eq!(a.first().map(|x| x.1), b.first().map(|x| x.1));

        // Open a block comment at line 10: line 155 must turn into a comment.
        let p = rope.line_to_char(10);
        rope.insert(p, "/*\n");
        h.edited(10, 1);
        // Stale colours stay visible (shifted) until fresh ones arrive.
        assert!(h.spans(156).is_some());
        assert!(h.pending(150..160));
        wait_fresh(&mut h, &ctx, &rope, 150..160);
        let c = colored_text(&h, &rope, 156);
        assert_eq!(c.len(), 1, "whole line is one comment span: {c:?}");
    }

    #[test]
    fn snippets_are_coloured_per_line() {
        let out = highlight_snippet("rust", "fn main() {\n    let x = 1;\n}", true).unwrap();
        assert_eq!(out.len(), 3);
        assert!(!out[0].is_empty(), "keyword coloured");
        assert!(out.iter().flatten().all(|s| s.range.end <= 15));
        assert!(highlight_snippet("no-such-language", "x", true).is_none());
        assert!(highlight_snippet("", "x", true).is_none());
        assert!(highlight_snippet("py", "def f():\n  pass", false).is_some());
    }

    #[test]
    fn plain_text_needs_no_worker() {
        let ctx = egui::Context::default();
        let rope = Rope::from_str("a\nb\n");
        let mut h = Highlighter::new();
        h.request(&ctx, ViewportId::ROOT, &rope, 0..2);
        assert!(h.worker.is_none());
        assert_eq!(h.name(), (None, true));
    }

    #[test]
    fn spans_merge_and_skip_default() {
        use syntect::highlighting::{Color, Style};
        let fg = Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        };
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let st = |c| Style {
            foreground: c,
            background: fg,
            font_style: FontStyle::empty(),
        };
        let spans = to_spans(
            [
                (st(red), 0..2),
                (st(red), 2..4),
                (st(fg), 4..6),
                (st(red), 6..9),
            ]
            .into_iter(),
            Some(fg),
            8,
        );
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].range, 0..4);
        assert_eq!(spans[1].range, 6..8);
    }
}
