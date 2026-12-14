//! A small `ssh_config` reader (`~/.ssh/config`, `Include`s and the system-wide file).
//!
//! Rules follow OpenSSH: keywords are case-insensitive, `Keyword value` and `Keyword=value` are
//! both fine, values may be quoted, `#` starts a comment, and for most options the **first**
//! value found wins (see [`Lookup`]). `Match` blocks are recognised but **never evaluated**
//! (in particular `Match exec` is not executed); they are skipped with a warning.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tangram_i18n::t::config_issue as m;

use crate::error::ConfigIssue;

/// Maximum nesting of `Include` (like OpenSSH).
const MAX_INCLUDE_DEPTH: usize = 16;

/// Keywords the resolver understands. Everything else is remembered in
/// [`SshConfig::notes`] and otherwise ignored.
const KNOWN_KEYS: &[&str] = &[
    "hostname",
    "user",
    "port",
    "identityfile",
    "identitiesonly",
    "identityagent",
    "proxyjump",
    "preferredauthentications",
    "pubkeyauthentication",
    "passwordauthentication",
    "kbdinteractiveauthentication",
    "serveraliveinterval",
    "serveralivecountmax",
    "connecttimeout",
    "userknownhostsfile",
    "stricthostkeychecking",
    "addkeystoagent",
];

/// Where the `ssh_config` files and the home folder are. Injectable for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshLocations {
    /// Home folder (`~`); relative `Include`s of the user file are relative to `<home>/.ssh`.
    pub home: PathBuf,
    /// Name of the local user (default for `User`, `%u`).
    pub local_user: String,
    /// The user file, normally `<home>/.ssh/config`.
    pub user_file: Option<PathBuf>,
    /// The system-wide file (`%PROGRAMDATA%\ssh\ssh_config` or `/etc/ssh/ssh_config`), read
    /// after the user file.
    pub system_file: Option<PathBuf>,
}

impl SshLocations {
    /// Locations of the real system.
    pub fn detect() -> Self {
        Self::resolve(&|k| std::env::var_os(k))
    }

    /// Like [`SshLocations::detect`] with an injectable environment.
    pub fn resolve(env: &dyn Fn(&str) -> Option<OsString>) -> Self {
        let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home: PathBuf = env(home_var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_default();
        let local_user = env(if cfg!(windows) { "USERNAME" } else { "USER" })
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_default();
        let user_file = (!home.as_os_str().is_empty()).then(|| home.join(".ssh").join("config"));
        let system_file = if cfg!(windows) {
            env("PROGRAMDATA")
                .filter(|v| !v.is_empty())
                .map(|p| PathBuf::from(p).join("ssh").join("ssh_config"))
        } else {
            Some(PathBuf::from("/etc/ssh/ssh_config"))
        };
        Self {
            home,
            local_user,
            user_file,
            system_file,
        }
    }

    /// No files at all (for tests that must not see the real configuration).
    pub fn none() -> Self {
        Self {
            home: PathBuf::new(),
            local_user: "localuser".into(),
            user_file: None,
            system_file: None,
        }
    }

    /// Only a user file `<home>/.ssh/config` below `home` (for tests).
    pub fn with_home(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            user_file: Some(home.join(".ssh").join("config")),
            home,
            local_user: "localuser".into(),
            system_file: None,
        }
    }

    /// Folder for relative `Include`s of the user file.
    fn ssh_dir(&self) -> PathBuf {
        self.home.join(".ssh")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BlockKind {
    /// Entries before the first `Host`/`Match`; apply to every host.
    Global,
    Host,
    /// A `Match` block; never applied.
    Match,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    kind: BlockKind,
    patterns: Vec<String>,
    entries: Vec<(String, Vec<String>)>,
}

impl Block {
    fn global() -> Self {
        Self {
            kind: BlockKind::Global,
            patterns: Vec::new(),
            entries: Vec::new(),
        }
    }
}

/// All options of the blocks that apply to one host, in the order OpenSSH reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lookup {
    entries: Vec<(String, Vec<String>)>,
}

impl Lookup {
    /// The first occurrence of an option (the one that wins). `key` in lower case.
    pub fn first(&self, key: &str) -> Option<&[String]> {
        self.all(key).next()
    }

    /// The first argument of the first occurrence.
    pub fn first_value(&self, key: &str) -> Option<&str> {
        self.first(key).and_then(|v| v.first()).map(String::as_str)
    }

    /// All occurrences, in order (for options that accumulate, like `IdentityFile`).
    pub fn all(&self, key: &str) -> impl Iterator<Item = &[String]> + '_ {
        let key = key.to_owned();
        self.entries
            .iter()
            .filter(move |(k, _)| *k == key)
            .map(|(_, v)| v.as_slice())
    }
}

/// The parsed `ssh_config` files.
#[derive(Debug, Clone, Default)]
pub struct SshConfig {
    blocks: Vec<Block>,
    /// Every file that was looked at (also missing ones), for change detection.
    pub files: Vec<PathBuf>,
    /// Folders whose content an `Include` with a wildcard depends on, for change detection.
    pub dirs: Vec<PathBuf>,
    /// Things the user should know, e.g. skipped `Match` blocks.
    pub warnings: Vec<ConfigIssue>,
    /// Debug findings, e.g. unknown keywords (not meant for the user).
    pub notes: Vec<ConfigIssue>,
}

impl SshConfig {
    fn empty() -> Self {
        Self {
            blocks: vec![Block::global()],
            ..Self::default()
        }
    }

    /// Reads the user file and then the system file. Missing files are fine.
    pub fn load(loc: &SshLocations) -> Self {
        let mut p = Parser {
            cfg: Self::empty(),
            cur: 0,
        };
        if let Some(f) = &loc.user_file {
            p.parse_file(f, &loc.ssh_dir(), &loc.home, 0);
        }
        if let Some(f) = &loc.system_file {
            let base = f.parent().map(Path::to_path_buf).unwrap_or_default();
            p.parse_file(f, &base, &loc.home, 0);
        }
        p.cfg
    }

    /// Parses text (for tests); `Include`s are resolved relative to `base`.
    pub fn parse_str(text: &str, base: &Path, home: &Path) -> Self {
        let mut p = Parser {
            cfg: Self::empty(),
            cur: 0,
        };
        p.parse_text(text, Path::new("<text>"), base, home, 0);
        p.cfg
    }

    /// The concrete host aliases (names in `Host` lines without wildcards or negation), in file
    /// order, without duplicates. Placeholder hosts like `*` or `*.example` are left out.
    pub fn host_aliases(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in self.blocks.iter().filter(|b| b.kind == BlockKind::Host) {
            for p in &b.patterns {
                if p.starts_with('!') || p.contains(['*', '?']) {
                    continue;
                }
                if !out.iter().any(|o| o.eq_ignore_ascii_case(p)) {
                    out.push(p.clone());
                }
            }
        }
        out
    }

    /// Whether `alias` is one of [`SshConfig::host_aliases`].
    pub fn has_alias(&self, alias: &str) -> bool {
        self.host_aliases()
            .iter()
            .any(|a| a.eq_ignore_ascii_case(alias))
    }

    /// Whether a `Host` line (also a pattern like `*.example.org`) applies to `host`. The global
    /// part before the first `Host` and `Match` blocks do not count.
    pub fn host_matches(&self, host: &str) -> bool {
        self.blocks
            .iter()
            .any(|b| b.kind == BlockKind::Host && pattern_list_matches(&b.patterns, host))
    }

    /// All options of the blocks that apply to `host` (the name as typed by the user).
    pub fn lookup(&self, host: &str) -> Lookup {
        let mut entries = Vec::new();
        for b in &self.blocks {
            let applies = match b.kind {
                BlockKind::Global => true,
                BlockKind::Host => pattern_list_matches(&b.patterns, host),
                BlockKind::Match => false,
            };
            if applies {
                entries.extend(b.entries.iter().cloned());
            }
        }
        Lookup { entries }
    }
}

struct Parser {
    cfg: SshConfig,
    /// Index of the block new entries are added to.
    cur: usize,
}

impl Parser {
    fn parse_file(&mut self, path: &Path, base: &Path, home: &Path, depth: usize) {
        self.cfg.files.push(path.to_path_buf());
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                self.cfg
                    .warnings
                    .push(ConfigIssue::new(path, m::ssh_config_unreadable(e)));
                return;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        self.parse_text(text, path, base, home, depth);
    }

    fn parse_text(&mut self, text: &str, file: &Path, base: &Path, home: &Path, depth: usize) {
        for (i, raw) in text.lines().enumerate() {
            let line_no = i + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, rest)) = split_keyword(line) else {
                continue;
            };
            let args = split_args(rest);
            match key.as_str() {
                "host" => self.push_block(BlockKind::Host, args),
                "match" => {
                    self.cfg.warnings.push(ConfigIssue::at_line(
                        file,
                        Some(line_no),
                        m::ssh_match_skipped(),
                    ));
                    self.push_block(BlockKind::Match, args);
                }
                "include" => {
                    if depth >= MAX_INCLUDE_DEPTH {
                        self.cfg.notes.push(ConfigIssue::at_line(
                            file,
                            Some(line_no),
                            m::ssh_include_too_deep(),
                        ));
                        continue;
                    }
                    for arg in args {
                        let pat = expand_tilde(&arg, home);
                        let pat = if pat.is_absolute() || pat.has_root() {
                            pat
                        } else {
                            base.join(pat)
                        };
                        if !pat.to_string_lossy().contains(['*', '?']) {
                            // Watch a not (yet) existing file too, so that creating it is noticed.
                            self.cfg.files.push(pat.clone());
                        }
                        let found = glob_paths(&pat, &mut self.cfg.dirs);
                        for f in found {
                            if f.is_file() {
                                self.parse_file(&f, base, home, depth + 1);
                            }
                        }
                    }
                }
                _ => {
                    if !KNOWN_KEYS.contains(&key.as_str()) {
                        self.cfg.notes.push(ConfigIssue::at_line(
                            file,
                            Some(line_no),
                            m::ssh_unknown_keyword(&key),
                        ));
                    }
                    if !args.is_empty() {
                        self.cfg.blocks[self.cur].entries.push((key, args));
                    }
                }
            }
        }
    }

    fn push_block(&mut self, kind: BlockKind, patterns: Vec<String>) {
        self.cfg.blocks.push(Block {
            kind,
            patterns,
            entries: Vec::new(),
        });
        self.cur = self.cfg.blocks.len() - 1;
    }
}

/// Splits `Keyword value`, `Keyword=value` and `Keyword = value`; the keyword is lower-cased.
fn split_keyword(line: &str) -> Option<(String, &str)> {
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let key = &line[..end];
    if key.is_empty() {
        return None;
    }
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    Some((key.to_ascii_lowercase(), rest))
}

/// Splits arguments at whitespace; `"..."` groups; an unquoted `#` starts a comment.
pub(crate) fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut has = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quote = !in_quote;
                has = true;
            }
            c if c.is_whitespace() && !in_quote => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            '#' if !in_quote && !has => break,
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// Match of `text` against a pattern with `*` and `?`.
pub(crate) fn wildcard_match(pattern: &str, text: &str, case_insensitive: bool) -> bool {
    let norm = |s: &str| -> Vec<char> {
        if case_insensitive {
            s.chars().flat_map(char::to_lowercase).collect()
        } else {
            s.chars().collect()
        }
    };
    let (p, t) = (norm(pattern), norm(text));
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// OpenSSH pattern list: a negated pattern that matches excludes the host; otherwise at least
/// one positive pattern has to match.
fn pattern_list_matches(patterns: &[String], host: &str) -> bool {
    let mut positive = false;
    for p in patterns {
        if let Some(neg) = p.strip_prefix('!') {
            if wildcard_match(neg, host, true) {
                return false;
            }
        } else if wildcard_match(p, host, true) {
            positive = true;
        }
    }
    positive
}

/// Expands a leading `~` (also `~/` and `~\`) to `home`.
pub(crate) fn expand_tilde(s: &str, home: &Path) -> PathBuf {
    if s == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        return home.join(rest);
    }
    PathBuf::from(s)
}

/// Expands `*` / `?` in a path (all components). Folders that were listed are added to `dirs`.
/// Without wildcards the path itself is returned if it exists.
fn glob_paths(pattern: &Path, dirs: &mut Vec<PathBuf>) -> Vec<PathBuf> {
    let mut current = vec![PathBuf::new()];
    for comp in pattern.components() {
        let name = comp.as_os_str().to_string_lossy().into_owned();
        if !name.contains(['*', '?']) {
            for c in &mut current {
                c.push(comp.as_os_str());
            }
            continue;
        }
        let mut next = Vec::new();
        for dir in &current {
            dirs.push(dir.clone());
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut names: Vec<OsString> = rd
                .filter_map(Result::ok)
                .map(|e| e.file_name())
                .filter(|n| wildcard_match(&name, &n.to_string_lossy(), cfg!(windows)))
                .collect();
            names.sort();
            next.extend(names.into_iter().map(|n| dir.join(n)));
        }
        current = next;
    }
    current.retain(|p| p.exists());
    current
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testutil::TempDir;

    fn parse(text: &str) -> SshConfig {
        SshConfig::parse_str(text, Path::new("."), Path::new("/home/u"))
    }

    #[test]
    fn keyword_forms_quotes_and_comments() {
        let cfg = parse(
            "# comment\nHost web\n  HostName=web.example.org\n  user = \"alice\"\n  PORT 2222 # trailing\n  IdentityFile \"/a b/key\"\n",
        );
        let l = cfg.lookup("web");
        assert_eq!(l.first_value("hostname"), Some("web.example.org"));
        assert_eq!(l.first_value("user"), Some("alice"));
        assert_eq!(l.first_value("port"), Some("2222"));
        assert_eq!(l.first_value("identityfile"), Some("/a b/key"));
    }

    #[test]
    fn first_value_wins_and_identity_files_accumulate() {
        let cfg = parse(
            "Host a\n User one\n IdentityFile k1\nHost *\n User two\n IdentityFile k2\n Port 22\n",
        );
        let l = cfg.lookup("a");
        assert_eq!(l.first_value("user"), Some("one"));
        assert_eq!(l.first_value("port"), Some("22"));
        let keys: Vec<_> = l.all("identityfile").map(|v| v[0].clone()).collect();
        assert_eq!(keys, ["k1", "k2"]);
        assert_eq!(cfg.lookup("b").first_value("user"), Some("two"));
    }

    #[test]
    fn global_entries_before_first_host_apply_everywhere() {
        let cfg = parse("ServerAliveInterval 30\nHost a\n User x\n");
        assert_eq!(
            cfg.lookup("zzz").first_value("serveraliveinterval"),
            Some("30")
        );
    }

    #[test]
    fn patterns_wildcards_and_negation() {
        let cfg = parse("Host *.example.org !bad.example.org\n User u\nHost web?\n User v\n");
        assert_eq!(cfg.lookup("ok.example.org").first_value("user"), Some("u"));
        assert_eq!(cfg.lookup("bad.example.org").first_value("user"), None);
        assert_eq!(cfg.lookup("WEB1").first_value("user"), Some("v"));
        assert_eq!(cfg.lookup("web12").first_value("user"), None);
    }

    #[test]
    fn aliases_hide_placeholder_hosts() {
        let cfg = parse("Host *\n A b\nHost one two *.x !three four?\nHost ONE five\nMatch all\n");
        assert_eq!(cfg.host_aliases(), ["one", "two", "five"]);
        assert!(cfg.has_alias("TWO"));
        assert!(!cfg.has_alias("*"));
    }

    #[test]
    fn match_is_skipped_with_warning_and_never_applies() {
        let cfg =
            parse("Host a\n User one\nMatch exec \"echo hi\"\n User evil\nHost b\n User two\n");
        assert_eq!(cfg.warnings.len(), 1);
        assert_eq!(cfg.warnings[0].line, Some(3));
        assert_eq!(cfg.lookup("a").first_value("user"), Some("one"));
        assert_eq!(cfg.lookup("b").first_value("user"), Some("two"));
        assert_eq!(cfg.lookup("zzz").first_value("user"), None);
    }

    #[test]
    fn unknown_keys_go_to_notes_only() {
        let cfg = parse("Host a\n FooBar 1\n User x\n");
        assert!(cfg.warnings.is_empty());
        assert_eq!(cfg.notes.len(), 1);
        assert_eq!(cfg.lookup("a").first_value("user"), Some("x"));
    }

    #[test]
    fn wildcard_matching() {
        assert!(wildcard_match("*", "", true));
        assert!(wildcard_match("a*c", "abbbc", true));
        assert!(!wildcard_match("a*c", "abbbd", true));
        assert!(wildcard_match("a?c", "ABC", true));
        assert!(!wildcard_match("a?c", "ABC", false));
        assert!(wildcard_match("*b*", "abc", true));
        assert!(!wildcard_match("ab", "abc", true));
    }

    #[test]
    fn include_relative_glob_order_and_context() {
        let dir = TempDir::new("sshcfg-include");
        let ssh = dir.0.join(".ssh");
        std::fs::create_dir_all(ssh.join("conf.d")).unwrap();
        std::fs::write(
            ssh.join("config"),
            "Host first\n User main\nInclude conf.d/*.conf\nHost last\n User tail\n",
        )
        .unwrap();
        std::fs::write(ssh.join("conf.d").join("b.conf"), "Host fromb\n User b\n").unwrap();
        std::fs::write(ssh.join("conf.d").join("a.conf"), "Host froma\n User a\n").unwrap();
        std::fs::write(ssh.join("conf.d").join("skip.txt"), "Host nope\n").unwrap();
        let cfg = SshConfig::load(&SshLocations::with_home(&dir.0));
        assert_eq!(cfg.host_aliases(), ["first", "froma", "fromb", "last"]);
        assert_eq!(cfg.lookup("fromb").first_value("user"), Some("b"));
        assert!(cfg.files.iter().any(|f| f.ends_with("a.conf")));
        assert!(!cfg.dirs.is_empty());
    }

    #[test]
    fn include_inside_host_block_applies_to_that_host() {
        let dir = TempDir::new("sshcfg-include-host");
        let ssh = dir.0.join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("config"), "Host a\n Include extra\n").unwrap();
        std::fs::write(ssh.join("extra"), "User fromextra\n").unwrap();
        let cfg = SshConfig::load(&SshLocations::with_home(&dir.0));
        assert_eq!(cfg.lookup("a").first_value("user"), Some("fromextra"));
        assert_eq!(cfg.lookup("b").first_value("user"), None);
    }

    #[test]
    fn missing_files_are_fine_and_user_file_wins_over_system_file() {
        let dir = TempDir::new("sshcfg-system");
        let ssh = dir.0.join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("config"), "Host *\n User mine\n").unwrap();
        let sys = dir.0.join("sys_config");
        std::fs::write(&sys, "Host *\n User system\n Port 99\n").unwrap();
        let mut loc = SshLocations::with_home(&dir.0);
        loc.system_file = Some(sys);
        let cfg = SshConfig::load(&loc);
        let l = cfg.lookup("h");
        assert_eq!(l.first_value("user"), Some("mine"));
        assert_eq!(l.first_value("port"), Some("99"));

        let none = SshConfig::load(&SshLocations::with_home(dir.0.join("missing")));
        assert!(none.host_aliases().is_empty());
        assert_eq!(none.files.len(), 1);
    }
}
