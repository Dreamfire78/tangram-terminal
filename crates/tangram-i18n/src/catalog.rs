//! Catalog files `i18n/<lang>/<area>.txt`: parser, consistency checks and code generation.
//!
//! Shared by `build.rs` (via `#[path]`) and the unit tests, so the build and the tests apply the same rules.
//! A broken catalog (syntax, a key or placeholder missing in one language) stops the build.
//!
//! Format, one message per line (blank lines and lines starting with `#` are ignored):
//!
//! ```text
//! no-connection = No connection
//! tooltip = Connections: {up} up\nYellow: {busy} connecting
//! connections[one] = {n} connection
//! connections[other] = {n} connections
//! ```
//!
//! Keys are `[a-z][a-z0-9-]*` and become function names (`-` → `_`). `{name}` is a placeholder (becomes a
//! parameter), `{{`/`}}` are literal braces, `\n` a line break, `\\` a backslash. A key with `[one]`/`[other]`
//! forms is a plural: its function takes `n: usize` first (one: `n == 1`, otherwise other, for de and en).
#![allow(dead_code)] // build.rs uses the generator, the tests use the checks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

/// Catalog folders, in the order of `Lang` (the pseudo language is derived from `en`).
pub const LANGS: [&str; 2] = ["en", "de"];

/// Marks around every catalog text in the pseudo language (ASCII: no missing glyphs).
pub const PSEUDO_OPEN: &str = "[[";
pub const PSEUDO_CLOSE: &str = "]]";

/// Piece of a message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Lit(String),
    Arg(String),
}

/// One message of an area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Single(Vec<Seg>),
    Plural { one: Vec<Seg>, other: Vec<Seg> },
}

impl Message {
    /// Names of all placeholders (of all forms).
    pub fn placeholders(&self) -> BTreeSet<String> {
        let forms: Vec<&Vec<Seg>> = match self {
            Self::Single(s) => vec![s],
            Self::Plural { one, other } => vec![one, other],
        };
        forms
            .into_iter()
            .flatten()
            .filter_map(|s| match s {
                Seg::Arg(a) => Some(a.clone()),
                Seg::Lit(_) => None,
            })
            .collect()
    }

    pub fn is_plural(&self) -> bool {
        matches!(self, Self::Plural { .. })
    }

    /// Parameter names in call order: `n` first for plurals, then the placeholders alphabetically (stable
    /// against rewording; only renaming a placeholder changes the order).
    pub fn params(&self) -> Vec<String> {
        let plural = self.is_plural();
        let mut p: Vec<String> = Vec::new();
        if plural {
            p.push("n".to_owned());
        }
        p.extend(
            self.placeholders()
                .into_iter()
                .filter(|a| !(plural && a == "n")),
        );
        p
    }
}

/// Messages of one area in one language, by key.
pub type Area = BTreeMap<String, Message>;

/// All areas: name → (en, de).
pub type Catalogs = BTreeMap<String, (Area, Area)>;

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
    "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true", "try", "type",
    "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "macro",
    "override", "priv", "typeof", "unsized", "virtual", "yield",
];

/// A valid name: `[a-z][a-z0-9_-]*` (`-` allowed only if `dash`), not a Rust keyword after `-` → `_`.
fn valid_name(name: &str, dash: bool) -> bool {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    first_ok
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || (dash && c == '-'))
        && !KEYWORDS.contains(&ident(name).as_str())
}

/// Rust identifier of a key or area name.
pub fn ident(name: &str) -> String {
    name.replace('-', "_")
}

/// Parses a message text into literal pieces and placeholders.
pub fn parse_text(src: &str) -> Result<Vec<Seg>, String> {
    let mut segs = Vec::new();
    let mut lit = String::new();
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => lit.push('\n'),
                Some('\\') => lit.push('\\'),
                other => {
                    return Err(format!(
                        "unknown escape `\\{}`",
                        other.map(String::from).unwrap_or_default()
                    ));
                }
            },
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                lit.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                lit.push('}');
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => return Err("unclosed `{`".to_owned()),
                    }
                }
                if !valid_name(&name, false) {
                    return Err(format!(
                        "bad placeholder `{{{name}}}` (lowercase letters, digits, `_`)"
                    ));
                }
                if !lit.is_empty() {
                    segs.push(Seg::Lit(std::mem::take(&mut lit)));
                }
                segs.push(Seg::Arg(name));
            }
            '}' => return Err("single `}` (write `}}`)".to_owned()),
            c => lit.push(c),
        }
    }
    if !lit.is_empty() {
        segs.push(Seg::Lit(lit));
    }
    Ok(segs)
}

/// Parses one catalog file. Errors carry the line number.
pub fn parse_area(src: &str) -> Result<Area, Vec<String>> {
    let mut area = Area::new();
    // Plural forms seen so far: name → (one, other, line of the first form).
    type Forms = (Option<Vec<Seg>>, Option<Vec<Seg>>, usize);
    let mut plural: BTreeMap<String, Forms> = BTreeMap::new();
    let mut errors = Vec::new();
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    for (i, line) in src.lines().enumerate() {
        let no = i + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            errors.push(format!("line {no}: expected `key = text`"));
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let (name, form) = match key.split_once('[') {
            Some((n, f)) => (n, Some(f.trim_end_matches(']'))),
            None => (key, None),
        };
        if !valid_name(name, true) {
            errors.push(format!(
                "line {no}: bad key `{key}` (lowercase letters, digits, `-`; no Rust keyword)"
            ));
            continue;
        }
        let segs = match parse_text(value) {
            Ok(s) => s,
            Err(e) => {
                errors.push(format!("line {no}: {e}"));
                continue;
            }
        };
        match form {
            None => {
                if area.contains_key(name) || plural.contains_key(name) {
                    errors.push(format!("line {no}: duplicate key `{name}`"));
                } else {
                    area.insert(name.to_owned(), Message::Single(segs));
                }
            }
            Some(f @ ("one" | "other")) => {
                if area.contains_key(name) {
                    errors.push(format!("line {no}: `{name}` is both plain and plural"));
                    continue;
                }
                let e = plural.entry(name.to_owned()).or_insert((None, None, no));
                let slot = if f == "one" { &mut e.0 } else { &mut e.1 };
                if slot.is_some() {
                    errors.push(format!("line {no}: duplicate key `{key}`"));
                }
                *slot = Some(segs);
            }
            Some(f) => errors.push(format!(
                "line {no}: unknown plural form `[{f}]` (one, other)"
            )),
        }
    }
    for (name, (one, other, no)) in plural {
        match (one, other) {
            (Some(one), Some(other)) => {
                area.insert(name, Message::Plural { one, other });
            }
            _ => errors.push(format!(
                "line {no}: plural `{name}` needs both `[one]` and `[other]`"
            )),
        }
    }
    if errors.is_empty() {
        Ok(area)
    } else {
        Err(errors)
    }
}

/// Differences between the English and the German messages of an area (keys, plural, placeholders).
pub fn check_pair(area: &str, en: &Area, de: &Area) -> Vec<String> {
    let mut errors = Vec::new();
    for key in en.keys().filter(|k| !de.contains_key(*k)) {
        errors.push(format!("{area}: `{key}` missing in de"));
    }
    for key in de.keys().filter(|k| !en.contains_key(*k)) {
        errors.push(format!("{area}: `{key}` missing in en"));
    }
    for (key, e) in en {
        let Some(d) = de.get(key) else { continue };
        if e.is_plural() != d.is_plural() {
            errors.push(format!("{area}: `{key}` is plural in only one language"));
        }
        let (pe, pd) = (e.placeholders(), d.placeholders());
        if pe != pd {
            errors.push(format!(
                "{area}: `{key}` placeholders differ: en {pe:?}, de {pd:?}"
            ));
        }
    }
    errors
}

/// Reads and checks all catalogs under `dir` (`dir/en/*.txt`, `dir/de/*.txt`).
pub fn load(dir: &Path) -> Result<Catalogs, Vec<String>> {
    let mut per_lang: Vec<BTreeMap<String, Area>> = Vec::new();
    let mut errors = Vec::new();
    for lang in LANGS {
        let mut areas = BTreeMap::new();
        let entries = match std::fs::read_dir(dir.join(lang)) {
            Ok(e) => e,
            Err(e) => {
                errors.push(format!("{}: {e}", dir.join(lang).display()));
                per_lang.push(areas);
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("txt") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
                continue;
            };
            if !valid_name(&name, false) {
                errors.push(format!(
                    "{lang}/{name}.txt: bad area name (lowercase letters, digits, `_`)"
                ));
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(src) => match parse_area(&src) {
                    Ok(a) => {
                        areas.insert(name, a);
                    }
                    Err(es) => {
                        errors.extend(es.into_iter().map(|e| format!("{lang}/{name}.txt {e}")))
                    }
                },
                Err(e) => errors.push(format!("{lang}/{name}.txt: {e}")),
            }
        }
        per_lang.push(areas);
    }
    let mut de = per_lang.pop().unwrap_or_default();
    let en = per_lang.pop().unwrap_or_default();
    let mut cats = Catalogs::new();
    for (name, e) in en {
        match de.remove(&name) {
            Some(d) => {
                errors.extend(check_pair(&name, &e, &d));
                cats.insert(name, (e, d));
            }
            None => errors.push(format!("de/{name}.txt missing")),
        }
    }
    errors.extend(de.keys().map(|n| format!("en/{n}.txt missing")));
    if errors.is_empty() {
        Ok(cats)
    } else {
        Err(errors)
    }
}

/// Rust expression of one form: `&[Seg::L("…"), Seg::A(0)]`.
fn form_code(segs: &[Seg], params: &[String], pseudo: bool) -> String {
    let mut out = String::from("&[");
    if pseudo {
        let _ = write!(out, "crate::Seg::L({PSEUDO_OPEN:?}), ");
    }
    for s in segs {
        match s {
            Seg::Lit(l) => {
                let _ = write!(out, "crate::Seg::L({l:?}), ");
            }
            Seg::Arg(a) => {
                let i = params.iter().position(|p| p == a).unwrap_or(0);
                let _ = write!(out, "crate::Seg::A({i}), ");
            }
        }
    }
    if pseudo {
        let _ = write!(out, "crate::Seg::L({PSEUDO_CLOSE:?}), ");
    }
    out.push(']');
    out
}

/// Readable text of a form for the doc comment (`{name}` for placeholders).
fn form_doc(segs: &[Seg]) -> String {
    segs.iter()
        .map(|s| match s {
            Seg::Lit(l) => l.replace('\n', "\\n").replace('`', "'"),
            Seg::Arg(a) => format!("{{{a}}}"),
        })
        .collect()
}

/// Generates the accessor modules (`pub mod <area> { pub fn <key>(…) -> crate::Text }`).
pub fn generate(cats: &Catalogs) -> String {
    let mut out =
        String::from("// Generated by build.rs from i18n/<lang>/<area>.txt. Do not edit.\n");
    for (area, (en, de)) in cats {
        let _ = writeln!(
            out,
            "\n/// Messages of `i18n/*/{area}.txt`.\npub mod {} {{",
            ident(area)
        );
        for (key, e) in en {
            let Some(d) = de.get(key) else { continue };
            let params = e.params();
            let forms: Vec<(&Vec<Seg>, &Vec<Seg>)> = match (e, d) {
                (Message::Single(a), Message::Single(b)) => vec![(a, b)],
                (
                    Message::Plural { one: a1, other: a2 },
                    Message::Plural { one: b1, other: b2 },
                ) => {
                    vec![(a1, b1), (a2, b2)]
                }
                _ => continue,
            };
            let doc: Vec<String> = forms
                .iter()
                .map(|(a, _)| format!("`{}`", form_doc(a)))
                .collect();
            let _ = writeln!(out, "    /// {}", doc.join(" / "));
            if params.len() > 7 {
                out.push_str("    #[allow(clippy::too_many_arguments)]\n");
            }
            let sig: Vec<String> = params
                .iter()
                .map(|p| {
                    if p == "n" && e.is_plural() {
                        "n: usize".to_owned()
                    } else {
                        format!("{p}: impl Into<crate::Arg>")
                    }
                })
                .collect();
            let _ = writeln!(
                out,
                "    pub fn {}({}) -> crate::Text {{",
                ident(key),
                sig.join(", ")
            );
            out.push_str("        static M: crate::Msg = crate::Msg { forms: &[\n");
            for (a, b) in &forms {
                let _ = writeln!(
                    out,
                    "            [{}, {}, {}],",
                    form_code(a, &params, false),
                    form_code(b, &params, false),
                    form_code(a, &params, true)
                );
            }
            out.push_str("        ] };\n");
            let args: Vec<String> = params
                .iter()
                .map(|p| {
                    if p == "n" && e.is_plural() {
                        "crate::Arg::from(n)".to_owned()
                    } else {
                        format!("{p}.into()")
                    }
                })
                .collect();
            let n = if e.is_plural() { "n as u64" } else { "0" };
            let _ = writeln!(
                out,
                "        crate::Text::msg(&M, {n}, vec![{}])\n    }}",
                args.join(", ")
            );
        }
        out.push_str("}\n");
    }
    out
}
