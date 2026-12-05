//! The i18n ratchet (`docs/i18n.md`): scans the product sources of the workspace.
//!
//! Every product file of `app/` and `crates/` must not
//! - switch off the egui text ban (`allow(clippy::disallowed_methods)`, see `clippy.toml`),
//! - contain a string literal with German letters (äöüß, „ ‚) outside tests,
//! - pass a literal with words (or `format!` with words) to the ways out for data (`Text::data`,
//!   `PainterText::layout_no_wrap_data`, see `DATA_WAYS`),
//! - set a window title directly (`ViewportCommand::Title`; use `tangram_i18n_egui::title_command`).
//!
//! The list of files not converted yet (`scripts/i18n-pending.txt`) is empty and must stay so: no
//! file is exempt. Not scanned: tests (`tests/`,
//! `tests.rs`, `*_tests.rs`, `#[cfg(test)]` items), examples, benches, build scripts, `spikes/`, `vendor/`.

use std::path::{Path, PathBuf};

/// The ways out for data shown as it is: their first argument must not be a literal with words.
const DATA_WAYS: [&str; 2] = ["Text::data(", "layout_no_wrap_data("];
/// The wrapper crate: the one place allowed to call egui's text entry points.
const WRAPPER: &str = "crates/tangram-i18n-egui/src/lib.rs";
const LIST: &str = "scripts/i18n-pending.txt";
/// Lint names that would switch the ban off: the lint itself and its groups (`allow(dead_code,
/// clippy::disallowed_methods)`, `allow(clippy::style)`, `allow(clippy::all)` …).
const BAN_LINTS: [&str; 3] = ["clippy::disallowed_methods", "clippy::style", "clippy::all"];
/// Entries `clippy.toml` must keep (a removed ban would silently disable the check).
const REQUIRED_BANS: [&str; 5] = [
    "\"egui::Ui::label\"",
    "\"egui::Ui::button\"",
    "\"egui::Response::on_hover_text\"",
    "\"egui::Painter::text\"",
    "\"egui::RichText::new\"",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// Relative path with `/`.
fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

fn is_test_or_tool(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    rel.split('/')
        .any(|c| matches!(c, "tests" | "examples" | "benches" | "target"))
        || name == "build.rs"
        || name == "tests.rs"
        || name.ends_with("_tests.rs")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target" || n == "i18n") {
                continue;
            }
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Product sources: `app/**/*.rs`, `crates/**/*.rs` without tests, examples and build scripts.
fn product_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    rust_files(&root.join("app"), &mut files);
    rust_files(&root.join("crates"), &mut files);
    let mut v: Vec<String> = files
        .iter()
        .map(|p| rel(root, p))
        .filter(|r| !is_test_or_tool(r))
        .collect();
    v.sort();
    v
}

fn pending_list(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join(LIST))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.replace('\\', "/"))
        .collect()
}

// ----- a small Rust lexer: comments removed, string literals recorded ---------------------------

/// A string literal: char range in the source (quotes included) and its content.
struct Lit {
    start: usize,
    content: String,
}

/// The source as chars with comments and literal contents replaced by spaces, plus the literals.
struct Scan {
    code: Vec<char>,
    lits: Vec<Lit>,
}

fn scan(src: &str) -> Scan {
    let s: Vec<char> = src.chars().collect();
    let mut code = s.clone();
    let mut lits = Vec::new();
    let blank = |code: &mut Vec<char>, a: usize, b: usize| {
        for c in code.iter_mut().take(b.min(s.len())).skip(a) {
            if *c != '\n' {
                *c = ' ';
            }
        }
    };
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let next = s.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            let end = s[i..]
                .iter()
                .position(|&c| c == '\n')
                .map_or(s.len(), |p| i + p);
            blank(&mut code, i, end);
            i = end;
        } else if c == '/' && next == Some('*') {
            let (mut depth, mut j) = (1, i + 2);
            while j < s.len() && depth > 0 {
                if s[j] == '/' && s.get(j + 1) == Some(&'*') {
                    depth += 1;
                    j += 2;
                } else if s[j] == '*' && s.get(j + 1) == Some(&'/') {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            blank(&mut code, i, j);
            i = j;
        } else if c == 'r'
            && (next == Some('#') || next == Some('"'))
            && (i == 0 || !ident(s[i - 1]) || s[i - 1] == 'b')
        {
            // Raw string r#"…"# (also br"…").
            let mut j = i + 1;
            let mut hashes = 0;
            while s.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if s.get(j) != Some(&'"') {
                i += 1;
                continue;
            }
            let body = j + 1;
            let mut k = body;
            let end = loop {
                if k >= s.len() {
                    break s.len();
                }
                if s[k] == '"' && (0..hashes).all(|h| s.get(k + 1 + h) == Some(&'#')) {
                    break k;
                }
                k += 1;
            };
            lits.push(Lit {
                start: i,
                content: s[body..end].iter().collect(),
            });
            blank(&mut code, body, end);
            i = (end + 1 + hashes).min(s.len());
        } else if c == '"' {
            let mut j = i + 1;
            while j < s.len() && s[j] != '"' {
                j += if s[j] == '\\' { 2 } else { 1 };
            }
            let end = j.min(s.len());
            lits.push(Lit {
                start: i,
                content: s[i + 1..end].iter().collect(),
            });
            blank(&mut code, i + 1, end);
            i = end + 1;
        } else if c == '\'' {
            // Char literal ('x', '\n', '\u{..}', '"') or a lifetime/label ('a).
            if next == Some('\\') {
                // The closing quote follows the escaped char ('\n', '\'', '\u{..}').
                let end = s
                    .get(i + 3..)
                    .and_then(|r| r.iter().position(|&c| c == '\''))
                    .map_or(s.len(), |p| i + 3 + p + 1);
                blank(&mut code, i + 1, end.saturating_sub(1));
                i = end;
            } else if s.get(i + 2) == Some(&'\'') {
                blank(&mut code, i + 1, i + 2);
                i += 3;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    Scan { code, lits }
}

fn find_all(code: &[char], pat: &str) -> Vec<usize> {
    let p: Vec<char> = pat.chars().collect();
    (0..code.len().saturating_sub(p.len() - 1))
        .filter(|&i| code[i..].starts_with(&p))
        .collect()
}

/// Char ranges of `#[cfg(test)]` items (module, function, …).
fn test_ranges(code: &[char]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for start in find_all(code, "#[cfg(test)]") {
        let mut j = start;
        let mut depth = 0usize;
        let end = loop {
            let Some(&c) = code.get(j) else {
                break code.len();
            };
            match c {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break j + 1;
                    }
                }
                ';' if depth == 0 => break j + 1,
                _ => {}
            }
            j += 1;
        };
        ranges.push((start, end));
    }
    ranges
}

const GERMAN: &[char] = &['ä', 'ö', 'ü', 'Ä', 'Ö', 'Ü', 'ß', '„', '‚'];

/// A literal that contains words (two letters in a row outside `{…}` placeholders).
fn has_words(lit: &str) -> bool {
    let mut depth = 0;
    let mut run = 0;
    for c in lit.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = (depth - 1).max(0),
            c if depth == 0 && c.is_alphabetic() => {
                run += 1;
                if run >= 2 {
                    return true;
                }
                continue;
            }
            _ => {}
        }
        run = 0;
    }
    false
}

/// The code (comments and literals blanked) names the ban lint or one of its groups.
fn switches_off_ban(code: &str) -> bool {
    silences_all_warnings(code)
        || BAN_LINTS.iter().any(|lint| {
            code.match_indices(lint).any(|(i, _)| {
                !code[i + lint.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        })
}

/// `allow(warnings)` / `expect(…, warnings)` silences every lint, the ban included.
fn silences_all_warnings(code: &str) -> bool {
    ["allow(", "expect("].iter().any(|kw| {
        code.match_indices(kw).any(|(i, _)| {
            let ident_before = code[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            let args = &code[i + kw.len()..];
            let args = &args[..args.find(')').unwrap_or(args.len())];
            !ident_before && args.split(',').any(|a| a.trim() == "warnings")
        })
    })
}

/// A `Cargo.toml` line that sets the ban lint or one of its groups (`style = "allow"` under `[lints.clippy]`).
fn configures_ban(toml: &str) -> bool {
    toml.lines().any(|l| {
        let key = l
            .split('=')
            .next()
            .unwrap_or_default()
            .trim()
            .trim_matches('"');
        l.contains('=') && matches!(key, "disallowed_methods" | "style" | "all" | "warnings")
    })
}

fn line_of(code: &[char], i: usize) -> usize {
    code[..i.min(code.len())]
        .iter()
        .filter(|&&c| c == '\n')
        .count()
        + 1
}

/// Violations of a file that is not on the list.
fn violations(path: &str, src: &str) -> Vec<String> {
    let sc = scan(src);
    let tests = test_ranges(&sc.code);
    let in_test = |i: usize| tests.iter().any(|&(a, b)| i >= a && i < b);
    let mut v = Vec::new();
    let code_str: String = sc.code.iter().collect();
    if path != WRAPPER && switches_off_ban(&code_str) {
        v.push(format!(
            "{path}: switches off the egui text ban (clippy::disallowed_methods or its group)"
        ));
    }
    for i in find_all(&sc.code, "ViewportCommand::Title")
        .into_iter()
        .filter(|&i| !in_test(i) && path != WRAPPER)
    {
        v.push(format!(
            "{path}:{}: window title without tangram_i18n_egui::title_command",
            line_of(&sc.code, i)
        ));
    }
    for lit in sc.lits.iter().filter(|l| !in_test(l.start)) {
        if lit.content.contains(GERMAN) {
            v.push(format!(
                "{path}:{}: German literal text {:?}",
                line_of(&sc.code, lit.start),
                lit.content
            ));
        }
    }
    for (way, i) in DATA_WAYS
        .iter()
        .flat_map(|way| find_all(&sc.code, way).into_iter().map(move |i| (*way, i)))
        .filter(|&(_, i)| !in_test(i))
    {
        let mut j = i + way.len();
        let skip_ws = |j: &mut usize| {
            while sc.code.get(*j).is_some_and(|c| c.is_whitespace()) {
                *j += 1;
            }
        };
        skip_ws(&mut j);
        if sc.code.get(j) == Some(&'&') {
            j += 1;
            skip_ws(&mut j);
        }
        if sc.code[j..].starts_with(&['f', 'o', 'r', 'm', 'a', 't', '!', '(']) {
            j += "format!(".len();
            skip_ws(&mut j);
        }
        if let Some(lit) = sc.lits.iter().find(|l| l.start == j)
            && has_words(&lit.content)
        {
            v.push(format!(
                "{path}:{}: {}…) with words {:?} (UI words belong in the catalogs)",
                line_of(&sc.code, i),
                way.trim_end_matches('('),
                lit.content
            ));
        }
    }
    v
}

#[test]
fn product_files_have_no_literal_ui_text() {
    let root = root();
    let mut errors = Vec::new();
    for f in product_files(&root) {
        let Ok(src) = std::fs::read_to_string(root.join(&f)) else {
            continue;
        };
        errors.extend(violations(&f, &src));
    }
    assert!(
        errors.is_empty(),
        "i18n check (docs/i18n.md): visible text must come from the tangram-i18n catalogs.\n{}\n",
        errors.join("\n")
    );
}

#[test]
fn pending_list_is_empty() {
    // Every file is converted; new files never go on the list (docs/i18n.md).
    let list = pending_list(&root());
    assert!(
        list.is_empty(),
        "{LIST} must stay empty: convert these files to the tangram-i18n catalogs instead:
{}",
        list.join(
            "
"
        )
    );
}

#[test]
fn the_ban_cannot_be_switched_off_by_configuration() {
    let root = root();
    let clippy = std::fs::read_to_string(root.join("clippy.toml")).unwrap_or_default();
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    assert!(
        !configures_ban(&manifest),
        "Cargo.toml must not configure the ban lint or its groups"
    );
    let cargo_config =
        std::fs::read_to_string(root.join(".cargo").join("config.toml")).unwrap_or_default();
    assert!(
        !["clippy::", "warnings", "cap-lints"]
            .iter()
            .any(|flag| cargo_config.contains(flag)),
        ".cargo/config.toml must not pass clippy lint flags"
    );
    for ban in REQUIRED_BANS {
        assert!(clippy.contains(ban), "clippy.toml lost the ban {ban}");
    }
    let mut files = Vec::new();
    for dir in ["app", "crates"] {
        collect_named(&root.join(dir), &mut files);
    }
    for p in files {
        let r = rel(&root, &p);
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        assert!(
            !matches!(name, "clippy.toml" | ".clippy.toml"),
            "{r}: a clippy.toml below the root replaces the root one (and its text ban)"
        );
        if name == "Cargo.toml" {
            let src = std::fs::read_to_string(&p).unwrap_or_default();
            assert!(
                !configures_ban(&src),
                "{r}: must not configure clippy::disallowed_methods or its groups"
            );
        }
    }
}

fn collect_named(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "target") {
                collect_named(&p, out);
            }
        } else if p
            .file_name()
            .is_some_and(|n| n == "clippy.toml" || n == ".clippy.toml" || n == "Cargo.toml")
        {
            out.push(p);
        }
    }
}

// ----- the checker itself ----------------------------------------------------------------------

#[test]
fn checker_finds_what_it_must_and_ignores_comments_and_tests() {
    let bad = r##"
fn a() {
    let x = "Größe";
    let y = Text::data("Hello world");
    let z = Text::data(format!("Host {name}"));
    ctx.send_viewport_cmd(ViewportCommand::Title(s));
    let g = painter.layout_no_wrap_data("Hello world", font, color);
    let h = painter.layout_no_wrap_data(&format!("Host {name}"), font, color);
}
#[allow(clippy::disallowed_methods)]
fn b() {}
"##;
    let v = violations("x.rs", bad);
    assert_eq!(v.len(), 7, "{v:#?}");
    for sneaky in [
        "#[allow(dead_code, clippy::disallowed_methods)]
fn c() {}",
        "#![allow(clippy::style)]",
        "#[expect(clippy::all)]
fn d() {}",
        "#![allow(warnings)]",
        "#[allow(dead_code, warnings)]
fn e() {}",
    ] {
        assert_eq!(violations("x.rs", sneaky).len(), 1, "{sneaky}");
    }
    // Other lints of the same name prefix are fine.
    assert!(
        violations(
            "x.rs",
            "#[allow(clippy::style_x, clippy::allow_attributes)]"
        )
        .is_empty()
    );
    assert!(configures_ban(
        "[lints.clippy]
style = \"allow\"
"
    ));
    assert!(configures_ban("disallowed_methods = \"allow\""));
    assert!(configures_ban("warnings = \"allow\""));
    // Calls and identifiers named like lints are fine.
    assert!(
        violations(
            "x.rs",
            "fn f() { disallow(warnings); allow(warnings_seen, 1); }"
        )
        .is_empty()
    );
    assert!(!configures_ban(
        "[package]
name = \"x\"
"
    ));
    let good = r##"
// A comment with „quotes“ and Größe is fine; so is "Größe" in a comment.
/* block „comment“ */
fn a() {
    let c = '"';
    let q = ['\'', '\\', '\u{201e}'];
    let l: &'static str = "plain";
    let d = Text::data(path.display().to_string());
    let e = Text::data(format!("{host}:{port}"));
    let f = Text::data("H");
    let g = painter.layout_no_wrap_data(text, font, color);
    let h = painter.layout_no_wrap_data(&run, font, color);
    let r = r#"raw "with" quotes"#;
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() { assert_eq!(x(), "Größe"); }
}
"##;
    assert_eq!(violations("x.rs", good), Vec::<String>::new());
}

#[test]
fn test_files_and_tools_are_not_scanned() {
    for f in [
        "crates/a/tests/x.rs",
        "crates/a/examples/demo.rs",
        "crates/a/build.rs",
        "app/src/x_tests.rs",
        "app/src/view/tests.rs",
    ] {
        assert!(is_test_or_tool(f), "{f}");
    }
    assert!(!is_test_or_tool("app/src/statusbar.rs"));
}
