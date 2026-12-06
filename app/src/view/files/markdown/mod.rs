//! Markdown preview: the document model built from `pulldown-cmark` events, link
//! resolution and the view ([`paint`]). Nothing is loaded from the network: pictures with a web
//! address are shown as links, links only open on a click (local files in the same block, web
//! addresses in the standard browser).

pub(crate) mod paint;

use std::ops::Range;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use tangram_editor::SnippetSpan;
use tangram_fs::PathStyle;
use tangram_i18n::t;

/// Where a link (or picture) points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// `http://` / `https://`: opens in the standard browser after a click.
    Web(String),
    /// `mailto:`: opens the mail program after a click.
    Mail(String),
    /// A local file (absolute, normalised).
    Local(String),
    /// `#heading` in this document.
    Anchor(String),
    /// Another scheme (`ftp:`, `javascript:`, ...): never opened.
    Unsupported(String),
}

/// Resolves `href` of a document in folder `base` of a file system with the path rules `style`.
pub(crate) fn resolve(href: &str, base: &str, style: PathStyle) -> Target {
    let h = href.trim();
    let lower = h.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Target::Web(h.to_owned());
    }
    if lower.starts_with("mailto:") {
        return Target::Mail(h.to_owned());
    }
    if let Some(a) = h.strip_prefix('#') {
        return Target::Anchor(percent_decode(a));
    }
    let path = if lower.starts_with("file:") {
        let rest = &h[5..];
        let rest = rest.trim_start_matches('/');
        // file:///C:/x -> C:/x; file:///home/x -> /home/x
        if style == PathStyle::Windows && (has_drive(rest) || cfg!(windows)) {
            rest.to_owned()
        } else {
            format!("/{rest}")
        }
    } else if has_scheme(h) {
        return Target::Unsupported(h.to_owned());
    } else {
        h.to_owned()
    };
    // Fragment and query are not part of the file name.
    let path = path.split(['#', '?']).next().unwrap_or_default();
    let path = percent_decode(path);
    if path.is_empty() {
        return Target::Unsupported(h.to_owned());
    }
    match style.normalize(&path, Some(base), None) {
        Ok(p) => Target::Local(p),
        Err(_) => Target::Unsupported(h.to_owned()),
    }
}

/// Whether `href` is a relative path (no scheme, no drive, no leading slash, not UNC).
pub(crate) fn is_relative(href: &str, style: PathStyle) -> bool {
    let h = href.trim();
    // `\` and `C:` are only special in Windows paths; in POSIX paths they belong to a name.
    let windows = style == PathStyle::Windows;
    !(h.is_empty()
        || h.starts_with('/')
        || (windows && h.starts_with('\\'))
        || h.starts_with('#')
        || (windows && has_drive(h))
        || has_scheme(h))
}

/// Whether `href` is an absolute local or network path (not a web address or an anchor).
pub(crate) fn is_external_path(href: &str, style: PathStyle) -> bool {
    let h = href.trim();
    !h.is_empty() && !is_relative(h, style) && !h.starts_with('#') && !has_scheme(h)
}

/// A network path (backslash pair or two slashes, then the server).
pub(crate) fn is_unc(path: &str) -> bool {
    path.starts_with("\\\\") || path.starts_with("//")
}

fn has_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// `scheme:` with at least two letters (a drive letter is no scheme).
fn has_scheme(s: &str) -> bool {
    match s.find(':') {
        Some(i) if i >= 2 => s[..i]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')),
        _ => false,
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Heading anchors like GitHub: lower case, spaces to `-`, punctuation dropped.
pub(crate) fn slug(text: &str) -> String {
    let mut s = String::new();
    for c in text.trim().chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            s.extend(c.to_lowercase());
        } else if c == ' ' {
            s.push('-');
        }
    }
    s
}

/// Text style of a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// Index into [`Doc::links`].
    pub link: Option<usize>,
}

/// A run of text with one style (byte range into [`Inline::text`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    pub range: Range<usize>,
    pub style: Style,
}

/// Text of a paragraph, heading or table cell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Inline {
    pub text: String,
    pub runs: Vec<Run>,
}

impl Inline {
    fn push(&mut self, s: &str, style: Style) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(s);
        match self.runs.last_mut() {
            Some(r) if r.style == style && r.range.end == start => r.range.end = self.text.len(),
            _ => self.runs.push(Run {
                range: start..self.text.len(),
                style,
            }),
        }
    }

    fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// Column alignment of a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Item {
    /// Task list item: checked or not.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Block {
    Heading(u8, Inline),
    Para(Inline),
    Code {
        lang: String,
        text: String,
        /// Syntax colours per line (`None`: unknown language).
        colors: Option<Vec<Vec<SnippetSpan>>>,
    },
    Quote(Vec<Block>),
    List {
        /// Number of the first item of an ordered list.
        start: Option<u64>,
        items: Vec<Item>,
    },
    Table {
        aligns: Vec<Align>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    /// A picture from a local file (path absolute).
    Image {
        path: String,
        alt: String,
    },
    Rule,
}

/// A parsed document.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Doc {
    pub blocks: Vec<Block>,
    pub links: Vec<Target>,
    /// Pictures outside the document's folder (absolute or network path), each once. They load
    /// only when `parse` was told to allow them; otherwise they are shown as links.
    pub external: Vec<String>,
}

impl Doc {
    /// Local pictures of the document (to load).
    pub fn images(&self) -> Vec<String> {
        fn walk(blocks: &[Block], out: &mut Vec<String>) {
            for b in blocks {
                match b {
                    Block::Image { path, .. } if !out.contains(path) => out.push(path.clone()),
                    Block::Quote(inner) => walk(inner, out),
                    Block::List { items, .. } => {
                        for i in items {
                            walk(&i.blocks, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.blocks, &mut out);
        out
    }
}

enum Frame {
    Quote(Vec<Block>),
    List(Option<u64>, Vec<Item>),
    Item(Item),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InlineKind {
    Para,
    Heading(u8),
    Cell,
}

#[derive(Default)]
struct TableBuild {
    aligns: Vec<Align>,
    head: Vec<Inline>,
    rows: Vec<Vec<Inline>>,
    row: Vec<Inline>,
    in_head: bool,
}

struct Builder<'a> {
    base: &'a str,
    style: PathStyle,
    root: Vec<Block>,
    stack: Vec<Frame>,
    inline: Option<(InlineKind, Inline)>,
    bold: u32,
    italic: u32,
    strike: u32,
    link: Vec<usize>,
    links: Vec<Target>,
    code: Option<(String, String)>,
    table: Option<TableBuild>,
    /// Inside a picture: its target and the alt text so far.
    image: Option<(Target, String, bool)>,
    /// Pictures outside the document's folder may load.
    allow_external: bool,
    external: Vec<String>,
}

impl Builder<'_> {
    fn style(&self, code: bool) -> Style {
        Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link: self.link.last().copied(),
        }
    }

    fn push_block(&mut self, b: Block) {
        match self.stack.last_mut() {
            Some(Frame::Quote(v)) => v.push(b),
            Some(Frame::Item(i)) => i.blocks.push(b),
            Some(Frame::List(..)) | None => self.root.push(b),
        }
    }

    fn inline_mut(&mut self) -> &mut Inline {
        &mut self
            .inline
            .get_or_insert_with(|| (InlineKind::Para, Inline::default()))
            .1
    }

    fn text(&mut self, s: &str, code: bool) {
        if let Some((_, alt, _)) = &mut self.image {
            alt.push_str(s);
            return;
        }
        if let Some((_, buf)) = &mut self.code {
            buf.push_str(s);
            return;
        }
        let style = self.style(code);
        self.inline_mut().push(s, style);
    }

    fn flush(&mut self) {
        let Some((kind, inline)) = self.inline.take() else {
            return;
        };
        match kind {
            InlineKind::Cell => {
                if let Some(t) = &mut self.table {
                    t.row.push(inline);
                }
            }
            InlineKind::Heading(l) => self.push_block(Block::Heading(l, inline)),
            InlineKind::Para if !inline.is_blank() => self.push_block(Block::Para(inline)),
            InlineKind::Para => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                self.flush();
                self.inline = Some((InlineKind::Para, Inline::default()));
            }
            Tag::Heading { level, .. } => {
                self.flush();
                let l = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.inline = Some((InlineKind::Heading(l), Inline::default()));
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.stack.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split([' ', ',', '{']).next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush();
                self.stack.push(Frame::List(start, Vec::new()));
            }
            Tag::Item => {
                self.flush();
                self.stack.push(Frame::Item(Item {
                    task: None,
                    blocks: Vec::new(),
                }));
            }
            Tag::Table(aligns) => {
                self.flush();
                self.table = Some(TableBuild {
                    aligns: aligns
                        .iter()
                        .map(|a| match a {
                            Alignment::Center => Align::Center,
                            Alignment::Right => Align::Right,
                            Alignment::Left | Alignment::None => Align::Left,
                        })
                        .collect(),
                    ..TableBuild::default()
                });
            }
            Tag::TableHead => {
                if let Some(t) = &mut self.table {
                    t.in_head = true;
                    t.row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(t) = &mut self.table {
                    t.row.clear();
                }
            }
            Tag::TableCell => self.inline = Some((InlineKind::Cell, Inline::default())),
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => {
                self.links.push(resolve(&dest_url, self.base, self.style));
                self.link.push(self.links.len() - 1);
            }
            Tag::Image { dest_url, .. } => {
                // Checked before and after percent-decoding (`%5C%5Cserver` is UNC too).
                let rel = is_relative(&dest_url, self.style)
                    && is_relative(&percent_decode(&dest_url), self.style);
                self.image = Some((
                    resolve(&dest_url, self.base, self.style),
                    String::new(),
                    rel,
                ));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.flush(),
            TagEnd::BlockQuote(_) => {
                self.flush();
                if let Some(Frame::Quote(v)) = self.stack.pop() {
                    self.push_block(Block::Quote(v));
                }
            }
            TagEnd::CodeBlock => {
                if let Some((lang, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    self.push_block(Block::Code {
                        lang,
                        text,
                        colors: None,
                    });
                }
            }
            TagEnd::Item => {
                self.flush();
                if let Some(Frame::Item(item)) = self.stack.pop()
                    && let Some(Frame::List(_, items)) = self.stack.last_mut()
                {
                    items.push(item);
                }
            }
            TagEnd::List(_) => {
                self.flush();
                if let Some(Frame::List(start, items)) = self.stack.pop() {
                    self.push_block(Block::List { start, items });
                }
            }
            TagEnd::TableCell => self.flush(),
            TagEnd::TableHead => {
                if let Some(t) = &mut self.table {
                    t.head = std::mem::take(&mut t.row);
                    t.in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = &mut self.table {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.push_block(Block::Table {
                        aligns: t.aligns,
                        head: t.head,
                        rows: t.rows,
                    });
                }
            }
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => {
                self.link.pop();
            }
            TagEnd::Image => {
                if let Some((target, alt, rel)) = self.image.take() {
                    match target {
                        // Pictures outside the document's folder (absolute or UNC path) could
                        // reach a network share: they load only after the user allowed it.
                        Target::Local(path)
                            if (rel || self.allow_external)
                                && self.inline_kind() != Some(InlineKind::Cell) =>
                        {
                            if !rel && !self.external.contains(&path) {
                                self.external.push(path.clone());
                            }
                            // A picture is a block of its own; the paragraph goes on after it.
                            let kind = self.inline.as_ref().map(|i| i.0);
                            self.flush();
                            self.push_block(Block::Image { path, alt });
                            if let Some(k) = kind {
                                self.inline = Some((k, Inline::default()));
                            }
                        }
                        other => {
                            if let Target::Local(path) = &other
                                && !rel
                                && self.inline_kind() != Some(InlineKind::Cell)
                                && !self.external.contains(path)
                            {
                                self.external.push(path.clone());
                            }
                            // Web pictures are never loaded: shown as a link.
                            self.links.push(other);
                            let mut style = self.style(false);
                            style.link = Some(self.links.len() - 1);
                            let label = if alt.trim().is_empty() {
                                t::files::img_alt().resolve()
                            } else {
                                t::files::img_alt_named(alt.trim()).resolve()
                            };
                            self.inline_mut().push(&label, style);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn inline_kind(&self) -> Option<InlineKind> {
        self.inline.as_ref().map(|i| i.0)
    }

    fn event(&mut self, ev: Event) {
        match ev {
            Event::Start(t) => self.start(t),
            Event::End(t) => self.end(t),
            Event::Text(t) => self.text(&t, false),
            Event::Code(t) => self.text(&t, true),
            Event::InlineMath(t) | Event::DisplayMath(t) => self.text(&t, true),
            Event::Html(t) | Event::InlineHtml(t) => {
                // Raw HTML is shown as text (comments are dropped).
                if !t.trim_start().starts_with("<!--") && self.code.is_none() {
                    self.text(&t, true);
                }
            }
            Event::SoftBreak => self.text(" ", false),
            Event::HardBreak => self.text("\n", false),
            Event::Rule => {
                self.flush();
                self.push_block(Block::Rule);
            }
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Item(i)) = self.stack.last_mut() {
                    i.task = Some(checked);
                }
            }
            Event::FootnoteReference(t) => self.text(&format!("[{t}]"), false),
        }
    }
}

/// Parses `text` of a document in folder `base` (links and pictures are resolved against it).
pub(crate) fn parse(text: &str, base: &str, style: PathStyle, allow_external: bool) -> Doc {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES;
    let mut b = Builder {
        base,
        style,
        root: Vec::new(),
        stack: Vec::new(),
        inline: None,
        bold: 0,
        italic: 0,
        strike: 0,
        link: Vec::new(),
        links: Vec::new(),
        code: None,
        table: None,
        image: None,
        allow_external,
        external: Vec::new(),
    };
    for ev in Parser::new_ext(text, opts) {
        b.event(ev);
    }
    b.flush();
    // Unclosed containers (cannot happen with pulldown-cmark, but never lose text).
    while let Some(f) = b.stack.pop() {
        match f {
            Frame::Quote(v) => b.push_block(Block::Quote(v)),
            Frame::List(start, items) => b.push_block(Block::List { start, items }),
            Frame::Item(i) => b.root.extend(i.blocks),
        }
    }
    Doc {
        blocks: b.root,
        links: b.links,
        external: b.external,
    }
}

/// Adds syntax colours to the code blocks (slow on first use: run on a worker thread).
pub(crate) fn highlight(doc: &mut Doc, dark: bool) {
    fn walk(blocks: &mut [Block], dark: bool) {
        for b in blocks {
            match b {
                Block::Code { lang, text, colors } => {
                    *colors = tangram_editor::highlight_snippet(lang, text, dark);
                }
                Block::Quote(inner) => walk(inner, dark),
                Block::List { items, .. } => {
                    for i in items {
                        walk(&mut i.blocks, dark);
                    }
                }
                _ => {}
            }
        }
    }
    walk(&mut doc.blocks, dark);
}

#[cfg(test)]
mod tests {
    use super::*;

    // The tests below run with the rules of the host; the POSIX ones at the end with `PathStyle::Posix`.
    fn resolve(href: &str, base: &str) -> Target {
        super::resolve(href, base, PathStyle::host())
    }

    fn parse(text: &str, base: &str) -> Doc {
        super::parse(text, base, PathStyle::host(), false)
    }

    fn is_relative(href: &str) -> bool {
        super::is_relative(href, PathStyle::host())
    }

    fn base() -> &'static str {
        if cfg!(windows) { "C:\\docs" } else { "/docs" }
    }

    fn local(rel: &str) -> String {
        tangram_fs::normalize(rel, Some(base()), None).unwrap()
    }

    #[test]
    fn links_resolve_with_posix_rules_on_any_host() {
        let p = PathStyle::Posix;
        let r = |h: &str| super::resolve(h, "/home/u/docs", p);
        assert_eq!(r("other.md"), Target::Local("/home/u/docs/other.md".into()));
        assert_eq!(
            r("sub/x.md#a"),
            Target::Local("/home/u/docs/sub/x.md".into())
        );
        assert_eq!(
            r("../up%20here.md"),
            Target::Local("/home/u/up here.md".into())
        );
        assert_eq!(r("/etc/hosts"), Target::Local("/etc/hosts".into()));
        assert_eq!(r("file:///var/a.md"), Target::Local("/var/a.md".into()));
        // A backslash and `C:` are ordinary name characters in POSIX paths.
        assert_eq!(r("a\\b.md"), Target::Local("/home/u/docs/a\\b.md".into()));
        assert!(super::is_relative("a\\b.png", p));
        assert!(!super::is_relative("/abs/a.png", p));
        assert!(!super::is_relative("https://x/a.png", p));
        let d = super::parse("![i](img/a.png) [l](../b.md)", "/home/u/docs", p, false);
        assert_eq!(d.images(), vec!["/home/u/docs/img/a.png".to_owned()]);
    }

    #[test]
    fn links_resolve_locally_or_stay_web() {
        assert_eq!(
            resolve("https://example.org/a", base()),
            Target::Web("https://example.org/a".into())
        );
        assert_eq!(resolve("HTTP://x", base()), Target::Web("HTTP://x".into()));
        assert_eq!(
            resolve("mailto:a@b", base()),
            Target::Mail("mailto:a@b".into())
        );
        assert_eq!(resolve("#Teil-2", base()), Target::Anchor("Teil-2".into()));
        assert_eq!(
            resolve("other.md", base()),
            Target::Local(local("other.md"))
        );
        assert_eq!(
            resolve("sub/x.md#abschnitt", base()),
            Target::Local(local("sub/x.md"))
        );
        assert_eq!(
            resolve("../up%20here.md", base()),
            Target::Local(local("../up here.md"))
        );
        assert!(matches!(
            resolve("javascript:alert(1)", base()),
            Target::Unsupported(_)
        ));
        assert!(matches!(
            resolve("ftp://h/x", base()),
            Target::Unsupported(_)
        ));
        assert!(matches!(resolve("", base()), Target::Unsupported(_)));
        #[cfg(windows)]
        {
            assert_eq!(
                resolve("file:///C:/t/a.md", base()),
                Target::Local("C:\\t\\a.md".into())
            );
            assert_eq!(
                resolve("D:\\x\\y.md", base()),
                Target::Local("D:\\x\\y.md".into())
            );
        }
    }

    #[test]
    fn blocks_and_styles() {
        let d = parse(
            "# Titel\n\nText **fett** und *kursiv* mit `code` und ~~weg~~.\n\n---\n\n> Zitat\n",
            base(),
        );
        assert_eq!(d.blocks.len(), 4);
        let Block::Heading(1, h) = &d.blocks[0] else {
            panic!("{:?}", d.blocks[0]);
        };
        assert_eq!(h.text, "Titel");
        let Block::Para(p) = &d.blocks[1] else {
            panic!()
        };
        assert_eq!(p.text, "Text fett und kursiv mit code und weg.");
        let styled = |word: &str| {
            p.runs
                .iter()
                .find(|r| &p.text[r.range.clone()] == word)
                .map(|r| r.style)
                .unwrap()
        };
        assert!(styled("fett").bold);
        assert!(styled("kursiv").italic);
        assert!(styled("code").code);
        assert!(styled("weg").strike);
        assert_eq!(d.blocks[2], Block::Rule);
        assert!(matches!(&d.blocks[3], Block::Quote(v) if v.len() == 1));
    }

    #[test]
    fn lists_tasks_tables_and_code() {
        let src = "- [x] fertig\n- [ ] offen\n\n3. drei\n4. vier\n\n| A | B |\n|:-:|--:|\n| 1 | 2 |\n\n```rust\nfn f() {}\n```\n";
        let mut d = parse(src, base());
        let Block::List { start: None, items } = &d.blocks[0] else {
            panic!("{:?}", d.blocks[0]);
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].task, Some(true));
        assert_eq!(items[1].task, Some(false));
        assert!(matches!(&items[0].blocks[0], Block::Para(p) if p.text == "fertig"));
        assert!(matches!(&d.blocks[1], Block::List { start: Some(3), items } if items.len() == 2));
        let Block::Table { aligns, head, rows } = &d.blocks[2] else {
            panic!("{:?}", d.blocks[2]);
        };
        assert_eq!(aligns, &[Align::Center, Align::Right]);
        assert_eq!(head.len(), 2);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1].text, "2");
        highlight(&mut d, true);
        let Block::Code { lang, text, colors } = &d.blocks[3] else {
            panic!()
        };
        assert_eq!(lang, "rust");
        assert_eq!(text, "fn f() {}");
        assert!(colors.is_some(), "rust is highlighted");
    }

    #[test]
    fn web_pictures_become_links_local_ones_blocks() {
        tangram_i18n::with_language(tangram_i18n::Lang::De, || {
            let d = parse(
                "Vorher ![Logo](https://example.org/logo.png) nachher\n\n![Bild](img/a.png)\n",
                base(),
            );
            let Block::Para(p) = &d.blocks[0] else {
                panic!("{:?}", d.blocks)
            };
            assert!(p.text.contains("[Bild: Logo]"), "{}", p.text);
            let link = p.runs.iter().find_map(|r| r.style.link).unwrap();
            assert_eq!(
                d.links[link],
                Target::Web("https://example.org/logo.png".into())
            );
            assert_eq!(
                d.blocks[1],
                Block::Image {
                    path: local("img/a.png"),
                    alt: "Bild".into()
                }
            );
            assert_eq!(d.images(), vec![local("img/a.png")]);
        });
    }

    #[test]
    fn external_pictures_load_only_when_allowed() {
        tangram_i18n::with_language(tangram_i18n::Lang::De, || {
            let text = "![unc](//server/share/a.png)

![abs](/abs/a.png)

![again](/abs/a.png)

![rel](a.png)

![web](https://x/y.png)

| h |
|---|
| ![c](/abs/cell.png) |
";
            let off = super::parse(text, base(), PathStyle::host(), false);
            assert_eq!(off.images(), vec![local("a.png")], "nothing external loads");
            assert_eq!(
                off.external.len(),
                2,
                "counted once each: {:?}",
                off.external
            );
            let on = super::parse(text, base(), PathStyle::host(), true);
            assert_eq!(on.external, off.external);
            let imgs = on.images();
            assert_eq!(imgs.len(), 3, "{imgs:?}");
            assert!(on.external.iter().all(|p| imgs.contains(p)));
            // A document without outside pictures asks nothing.
            let none = super::parse(
                "![r](a.png) ![w](https://x/y.png)",
                base(),
                PathStyle::host(),
                false,
            );
            assert!(none.external.is_empty());
        });
    }

    #[test]
    fn external_paths_are_told_from_anchors_and_addresses() {
        let w = PathStyle::Windows;
        assert!(is_external_path(r"C:\a.png", w));
        assert!(is_external_path(r"\\srv\share\a.png", w));
        assert!(is_external_path("/abs/a.png", PathStyle::Posix));
        assert!(!is_external_path("a.png", w));
        assert!(!is_external_path("https://x/a.png", w));
        assert!(!is_external_path("data:image/png;base64,AA", w));
        assert!(!is_external_path("#frag", w));
        assert!(is_unc(r"\\srv\share") && is_unc("//srv/share") && !is_unc("/srv"));
    }

    #[test]
    fn only_relative_pictures_load_by_themselves() {
        tangram_i18n::with_language(tangram_i18n::Lang::De, || {
            assert!(is_relative("img/a.png"));
            assert!(is_relative("../a.png"));
            // `\` and `C:` are special in Windows paths only (on Unix they belong to a file name).
            #[cfg(windows)]
            assert!(!is_relative("\\\\server\\share\\a.png"));
            assert!(!is_relative("//server/share/a.png"));
            assert!(!is_relative("/abs/a.png"));
            #[cfg(windows)]
            assert!(!is_relative("C:\\a.png"));
            assert!(!is_relative("file:///C:/a.png"));
            assert!(!is_relative("https://x/a.png"));
            assert!(!is_relative("data:image/png;base64,AAAA"));
            #[cfg(windows)]
            {
                let d = parse(
                    "![a](%5C%5Cserver%5Cshare%5Ca.png)

![b](%2F%2Fserver/share/b.png)

![c](C%3A%5Cx.png)
",
                    base(),
                );
                assert!(
                    d.images().is_empty(),
                    "encoded UNC/absolute paths never load by themselves"
                );
            }
            let d = parse(
                "![unc](//server/share/a.png)\n\n![abs](/abs/a.png)\n\n![rel](a.png)\n",
                base(),
            );
            assert_eq!(
                d.images(),
                vec![local("a.png")],
                "only the relative one loads"
            );
            assert!(
                matches!(&d.blocks[0], Block::Para(p) if p.text == "[Bild: unc]"),
                "{:?}",
                d.blocks[0]
            );
        });
    }

    #[test]
    fn links_are_indexed() {
        let d = parse("[eins](a.md) und [zwei](https://x.y)", base());
        assert_eq!(d.links.len(), 2);
        let Block::Para(p) = &d.blocks[0] else {
            panic!()
        };
        let runs: Vec<_> = p.runs.iter().filter_map(|r| r.style.link).collect();
        assert_eq!(runs, [0, 1]);
        assert_eq!(slug("Teil 2: Ende!"), "teil-2-ende");
    }
}
