//! `logview.toml`: settings of the log view: which files open as a log, and the
//! highlighting rules.
//!
//! ```toml
//! [[open]]
//! pattern = "*.log"          # * any text, ? one character, # one or more digits
//!
//! [[open]]
//! pattern = "*.txt"
//! min_size_mb = 10           # only files of at least this size
//!
//! [[rule]]
//! name = "Errors"
//! pattern = '\b(ERROR|FATAL)\b'
//! regex = true               # false: plain text
//! case_sensitive = true
//! color = "error"            # palette name (see LOG_COLORS) or "#rrggbb"
//! bold = true
//! whole_line = false         # true: colour the whole line, not only the match
//! level = "error"            # optional: the rule decides the level of the line
//! enabled = true
//!
//! [[level]]                  # only written with levels of the user or another order
//! id = "c1"                  # built-in: error, warning, info, debug (id only); own: c1, c2, …
//! name = "Audit"             # own levels only
//! color = "purple"           # own levels only: palette name or "#rrggbb"
//! ```
//!
//! A missing file, or a missing `open` / `rule` list, gives the factory defaults; an empty
//! list (`rule = []`) means "none". Entries that cannot be used are skipped with a warning; a
//! rule whose regular expression does not compile is kept but disabled
//! ([`LogRule::problem`]), so that the settings can show it with a hint.

use std::path::Path;

use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};

use tangram_i18n::t::config_logview as m;
use tangram_i18n::{Lang, Text};

use crate::edit::{save_error, write_atomic};
use crate::error::{ConfigIssue, find_key_line, line_col, read_file};
use crate::paths::Paths;
use crate::settings::push_comment;

/// Limit for compiled rule and filter regexes (protects against huge patterns); the same as
/// the editor search.
pub const LOG_REGEX_SIZE_LIMIT: usize = 4 * 1024 * 1024;

/// Colour names of the palette a rule may use ([`log_color_label`] gives the name for the user). The app maps
/// them to colours of the app design, so that they fit dark and light designs.
pub const LOG_COLORS: &[&str] = &[
    "error",
    "warning",
    "ok",
    "info",
    "accent",
    "purple",
    "cyan",
    "orange",
    "strong",
    "secondary",
    "muted",
];

/// The name of a palette colour for the user (a text that follows the language); `None` for a name that is not
/// in [`LOG_COLORS`].
pub fn log_color_label(color: &str) -> Option<Text> {
    Some(match color {
        "error" => m::color_error(),
        "warning" => m::color_warning(),
        "ok" => m::color_ok(),
        "info" => m::color_info(),
        "accent" => m::color_accent(),
        "purple" => m::color_purple(),
        "cyan" => m::color_cyan(),
        "orange" => m::color_orange(),
        "strong" => m::color_strong(),
        "secondary" => m::color_secondary(),
        "muted" => m::color_muted(),
        _ => return None,
    })
}

/// The built-in levels, in the factory order; their ids are also their names in `logview.toml` and in the
/// session.
pub const BUILTIN_LEVELS: [&str; 4] = ["error", "warning", "info", "debug"];

/// The id of "no level" (it is not a level of the list; it stands at the end of the buttons).
pub const NO_LEVEL_ID: &str = "none";

/// Most levels of the user.
pub const MAX_CUSTOM_LEVELS: usize = 12;

/// A level of a log line: one of the built-in ones or one of the user. The id never changes (rules and the
/// hidden levels of a session refer to it), the name can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLevelDef {
    /// `error`, `warning`, `info`, `debug` or the id of a level of the user (`c1`, `c2`, …).
    pub id: String,
    /// Name of a level of the user; empty for a built-in level (its name follows the language).
    pub name: String,
    /// Palette name or `#rrggbb` of a level of the user; empty for a built-in level (fixed colour).
    pub color: String,
}

impl LogLevelDef {
    /// The built-in level `id`, if it is one.
    pub fn builtin(id: &str) -> Option<Self> {
        BUILTIN_LEVELS.contains(&id).then(|| Self {
            id: id.to_owned(),
            name: String::new(),
            color: String::new(),
        })
    }

    /// A level of the user.
    pub fn custom(
        id: impl Into<String>,
        name: impl Into<String>,
        color: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            color: color.into(),
        }
    }

    /// Whether it is one of the levels every installation has (they cannot be removed).
    pub fn is_builtin(&self) -> bool {
        BUILTIN_LEVELS.contains(&self.id.as_str())
    }

    /// Name for the user (a text that follows the language for the built-in levels).
    pub fn label(&self) -> Text {
        match self.id.as_str() {
            "error" => m::level_error(),
            "warning" => m::level_warning(),
            "info" => m::level_info(),
            "debug" => m::level_debug(),
            _ => Text::data(self.name.clone()),
        }
    }
}

/// The factory levels: the four built-in ones.
pub fn default_log_levels() -> Vec<LogLevelDef> {
    BUILTIN_LEVELS
        .iter()
        .filter_map(|id| LogLevelDef::builtin(id))
        .collect()
}

/// An id for a new level of the user: `c` and eight hex digits that depend on the time and a counter, so
/// that the id of a deleted level is not given again (open blocks and stored sessions may still know it as
/// hidden). Not one of `levels`.
pub fn new_level_id(levels: &[LogLevelDef]) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    loop {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| {
            d.subsec_nanos() ^ (d.as_secs() as u32).rotate_left(11)
        });
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mixed = nanos.wrapping_add(n.wrapping_mul(0x9E37_79B9));
        let id = format!("c{mixed:08x}");
        if levels.iter().all(|l| l.id != id) {
            return id;
        }
    }
}

/// Whether `id` can be the id of a level of the user (`a-z`, `0-9`, `-`, `_`; not a built-in one or "none").
fn is_custom_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !BUILTIN_LEVELS.contains(&id)
        && id != NO_LEVEL_ID
}

/// The levels with all built-in ones present: a missing one goes to its factory place (but not behind the end).
fn complete_levels(mut levels: Vec<LogLevelDef>) -> Vec<LogLevelDef> {
    for (i, id) in BUILTIN_LEVELS.iter().enumerate() {
        if levels.iter().all(|l| l.id != *id)
            && let Some(l) = LogLevelDef::builtin(id)
        {
            levels.insert(i.min(levels.len()), l);
        }
    }
    levels
}

/// A file name pattern that opens as a log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogOpenPattern {
    /// `*` any text, `?` one character, `#` one or more digits; case-insensitive.
    pub pattern: String,
    /// Only files of at least this many MB (0: any size).
    pub min_size_mb: u64,
}

impl LogOpenPattern {
    /// A pattern for files of at least `min_size_mb` MB (0: any size).
    pub fn new(pattern: impl Into<String>, min_size_mb: u64) -> Self {
        Self {
            pattern: pattern.into(),
            min_size_mb,
        }
    }

    /// Whether a file `name` of `size` bytes matches.
    pub fn matches(&self, name: &str, size: u64) -> bool {
        size >= self.min_size_mb.saturating_mul(1024 * 1024) && glob_match(&self.pattern, name)
    }
}

/// Case-insensitive match of `name` against `pattern` (`*`, `?`, `#` = one or more digits).
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern
        .trim()
        .chars()
        .flat_map(char::to_lowercase)
        .collect();
    let n: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    glob_at(&p, &n)
}

fn glob_at(p: &[char], n: &[char]) -> bool {
    match p.split_first() {
        None => n.is_empty(),
        Some(('*', rest)) => (0..=n.len()).any(|i| glob_at(rest, &n[i..])),
        Some(('?', rest)) => !n.is_empty() && glob_at(rest, &n[1..]),
        Some(('#', rest)) => {
            let digits = n.iter().take_while(|c| c.is_ascii_digit()).count();
            (1..=digits).any(|i| glob_at(rest, &n[i..]))
        }
        Some((c, rest)) => n.first() == Some(c) && glob_at(rest, &n[1..]),
    }
}

/// A highlighting rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRule {
    /// Name shown in the rule list.
    pub name: String,
    /// Text or regular expression to look for, see `regex`.
    pub pattern: String,
    /// The pattern is a regular expression (otherwise plain text).
    pub regex: bool,
    /// Upper and lower case differ.
    pub case_sensitive: bool,
    /// Palette name ([`LOG_COLORS`]) or `#rrggbb`.
    pub color: String,
    /// Show the coloured text in bold.
    pub bold: bool,
    /// Colour the whole line instead of the match only.
    pub whole_line: bool,
    /// The rule decides the level of a line it matches (the id of a level, see [`LogLevelDef`]).
    pub level: Option<String>,
    /// Whether the rule is applied; a switched-off rule is kept in the file.
    pub enabled: bool,
}

impl LogRule {
    /// A plain-text rule in the accent colour.
    pub fn new(name: impl Into<String>, pattern: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            pattern: pattern.into(),
            regex: false,
            case_sensitive: false,
            color: "accent".into(),
            bold: false,
            whole_line: false,
            level: None,
            enabled: true,
        }
    }

    /// The name of the rule for the user: the factory rules and the unnamed ones (`Rule 3`) are shown in the
    /// current language (the stored name is the English one; names of earlier versions in any language are
    /// recognized), every other name as it is.
    pub fn display_name(&self) -> Text {
        if let Some(i) = factory_name_index(&self.name) {
            return (FACTORY_NAMES[i])();
        }
        if let Some(n) = numbered_name(&self.name) {
            return m::rule_numbered(n);
        }
        Text::data(self.name.clone())
    }

    /// The compiled pattern (plain text is escaped). `Err`: the message of the regex engine.
    pub fn compile(&self) -> Result<regex::Regex, String> {
        build_regex(&self.pattern, self.regex, self.case_sensitive)
    }

    /// Why the rule cannot be used (empty or invalid pattern, unknown colour), if so.
    pub fn problem(&self) -> Option<Text> {
        if self.pattern.is_empty() {
            return Some(m::problem_empty());
        }
        if let Err(e) = self.compile() {
            return Some(m::problem_regex(e));
        }
        if !is_valid_color(&self.color) {
            return Some(m::problem_color(&self.color));
        }
        None
    }

    /// Enabled and usable.
    pub fn is_active(&self) -> bool {
        self.enabled && self.problem().is_none()
    }
}

/// The rule that finds the lines of a level of the user by words: `words` is a list separated by commas, each
/// word matches as a whole word (no difference between upper and lower case). The rule has the colour of the level
/// and sets its level. `None`: no word.
pub fn level_words_rule(level: &LogLevelDef, words: &str) -> Option<LogRule> {
    let parts: Vec<String> = words
        .split(',')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| {
            // A word boundary only next to a character of a word (`[ERR]` has none).
            let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            let (first, last) = (w.chars().next(), w.chars().next_back());
            format!(
                "{}{}{}",
                if word(first) { r"\b" } else { "" },
                regex::escape(w),
                if word(last) { r"\b" } else { "" },
            )
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut rule = LogRule::new(level.name.clone(), format!("(?i:{})", parts.join("|")));
    rule.regex = true;
    rule.case_sensitive = true;
    rule.color = level.color.clone();
    rule.bold = true;
    rule.level = Some(level.id.clone());
    Some(rule)
}

/// Puts `rule` before the first rule with a level, so that it wins against the built-in rules (`FATAL` is also a
/// word of the rule "Error"): of two rules that match at the same place the earlier one decides the level.
pub fn insert_level_rule(rules: &mut Vec<LogRule>, rule: LogRule) {
    let at = rules
        .iter()
        .position(|r| r.level.is_some())
        .unwrap_or(rules.len());
    rules.insert(at, rule);
}

impl LogViewConfig {
    /// Number of rules that set the level `id`.
    pub fn rules_with_level(&self, id: &str) -> usize {
        self.rules
            .iter()
            .filter(|r| r.level.as_deref() == Some(id))
            .count()
    }

    /// Deletes the level of the user `id`: the rules that set it stay, without a level. Returns whether a level
    /// was deleted (a built-in level or an unknown id: no).
    pub fn remove_level(&mut self, id: &str) -> bool {
        let Some(i) = self
            .levels
            .iter()
            .position(|l| l.id == id && !l.is_builtin())
        else {
            return false;
        };
        self.levels.remove(i);
        for r in &mut self.rules {
            if r.level.as_deref() == Some(id) {
                r.level = None;
            }
        }
        true
    }

    /// Why `name` cannot be the name of the level `except` (a new level: `None`): empty, or the name of another
    /// level (no difference between upper and lower case; the built-in ones in both languages).
    pub fn level_name_problem(&self, name: &str, except: Option<&str>) -> Option<Text> {
        let name = name.trim();
        if name.is_empty() {
            return Some(m::problem_level_empty());
        }
        let same = |a: &str| a.trim().to_lowercase() == name.to_lowercase();
        let taken = self
            .levels
            .iter()
            .filter(|l| Some(l.id.as_str()) != except)
            .any(|l| {
                if l.is_builtin() {
                    [Lang::En, Lang::De]
                        .into_iter()
                        .any(|lang| same(&l.label().resolve_in(lang)))
                } else {
                    same(&l.name)
                }
            });
        taken.then(m::problem_level_taken)
    }
}

/// Compiles a pattern like the editor search does (same engine and limits). Plain text is
/// escaped. `Err`: the last line of the regex error.
pub fn build_regex(
    pattern: &str,
    regex: bool,
    case_sensitive: bool,
) -> Result<regex::Regex, String> {
    let source = if regex {
        pattern.to_owned()
    } else {
        regex::escape(pattern)
    };
    regex::RegexBuilder::new(&source)
        .case_insensitive(!case_sensitive)
        .size_limit(LOG_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| match e {
            regex::Error::Syntax(s) => s.lines().last().unwrap_or("").trim().to_owned(),
            other => other.to_string(),
        })
}

/// A palette name or `#rrggbb`.
pub fn is_valid_color(c: &str) -> bool {
    LOG_COLORS.contains(&c) || parse_hex_color(c).is_some()
}

/// `#rrggbb` as bytes.
pub fn parse_hex_color(c: &str) -> Option<[u8; 3]> {
    if c.len() != 7 {
        return None;
    }
    let rgb = crate::theme::Rgb::from_hex(c)?;
    Some([rgb.r, rgb.g, rgb.b])
}

/// Everything in `logview.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogViewConfig {
    /// File name patterns for which a file is opened as a log.
    pub open: Vec<LogOpenPattern>,
    /// The highlighting rules, applied in order.
    pub rules: Vec<LogRule>,
    /// All levels in the order of the buttons of the filter bar (the built-in ones always in it).
    pub levels: Vec<LogLevelDef>,
}

impl Default for LogViewConfig {
    fn default() -> Self {
        Self {
            open: default_log_patterns(),
            rules: default_log_rules(),
            levels: default_log_levels(),
        }
    }
}

impl LogViewConfig {
    /// Whether a file `name` of `size` bytes opens as a log by default.
    pub fn is_log_file(&self, name: &str, size: u64) -> bool {
        self.open.iter().any(|p| p.matches(name, size))
    }
}

/// Factory file patterns: `*.log`, `*.log.#`, `*.out`, `*.err`, `*.txt` from 10 MB.
pub fn default_log_patterns() -> Vec<LogOpenPattern> {
    vec![
        LogOpenPattern::new("*.log", 0),
        LogOpenPattern::new("*.log.#", 0),
        LogOpenPattern::new("*.out", 0),
        LogOpenPattern::new("*.err", 0),
        LogOpenPattern::new("*.txt", 10),
    ]
}

/// The names of the factory rules, in the order of [`default_log_rules`].
const FACTORY_NAMES: [fn() -> Text; 9] = [
    m::rule_level_error,
    m::rule_level_warning,
    m::rule_level_info,
    m::rule_level_debug,
    m::rule_timestamp_iso,
    m::rule_timestamp_syslog,
    m::rule_ip_address,
    m::rule_http_error,
    m::rule_exception,
];

/// The factory rule a stored name belongs to (the name in any language).
fn factory_name_index(name: &str) -> Option<usize> {
    FACTORY_NAMES.iter().position(|f| {
        [Lang::En, Lang::De]
            .into_iter()
            .any(|l| f().resolve_in(l) == name)
    })
}

/// `n` of a stored name "Rule {n}" (any language).
fn numbered_name(name: &str) -> Option<usize> {
    let rest = [Lang::En, Lang::De].into_iter().find_map(|l| {
        let template = m::rule_numbered(0).resolve_in(l);
        let prefix = template.strip_suffix('0')?;
        name.strip_prefix(prefix)
    })?;
    rest.parse().ok()
}

/// The stored (English) form of a name of a factory or unnamed rule; other names stay as they are.
fn canonical_rule_name(name: &str) -> String {
    if let Some(i) = factory_name_index(name) {
        return FACTORY_NAMES[i]().resolve_in(Lang::En);
    }
    if let Some(n) = numbered_name(name) {
        return m::rule_numbered(n).resolve_in(Lang::En);
    }
    name.to_owned()
}

/// Factory rules: levels, time stamps, IP addresses, HTTP error codes, exceptions. The names are the English
/// ones (stored as they are; [`LogRule::display_name`] shows them in the language of the user).
pub fn default_log_rules() -> Vec<LogRule> {
    let mut names = FACTORY_NAMES.iter().map(|f| f().resolve_in(Lang::En));
    let mut rule = |pattern: &str, color: &str, bold: bool, level: Option<&str>| LogRule {
        name: names.next().unwrap_or_default(),
        pattern: pattern.into(),
        regex: true,
        case_sensitive: true,
        color: color.into(),
        bold,
        whole_line: false,
        level: level.map(str::to_owned),
        enabled: true,
    };
    vec![
        rule(
            r"\b(?i:ERROR|ERR|FATAL|CRIT|CRITICAL|SEVERE|PANIC)\b",
            "error",
            true,
            Some("error"),
        ),
        rule(r"\b(?i:WARN|WARNING)\b", "warning", true, Some("warning")),
        rule(r"\b(?i:INFO|NOTICE)\b", "info", true, Some("info")),
        rule(
            r"\b(?i:DEBUG|TRACE|VERBOSE)\b",
            "muted",
            true,
            Some("debug"),
        ),
        rule(
            r"\b\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2}(?:[.,]\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?",
            "secondary",
            false,
            None,
        ),
        rule(
            r"\b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) [ \d]\d \d{2}:\d{2}:\d{2}\b",
            "secondary",
            false,
            None,
        ),
        rule(
            r"\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b|\b(?:[0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}\b",
            "cyan",
            false,
            None,
        ),
        rule(
            r#"(?:HTTP/\d(?:\.\d)?"? |\bstatus[=: ]+|" )([45]\d{2})\b"#,
            "error",
            true,
            None,
        ),
        rule(
            r"\b[\w.$]*(?:Exception|Error)\b|\bTraceback\b|^\s+at\s.+|^\s+File .+, line \d+",
            "purple",
            false,
            None,
        ),
    ]
}

const OPEN_KEYS: &[&str] = &["pattern", "min_size_mb"];
const LEVEL_KEYS: &[&str] = &["id", "name", "color"];
const RULE_KEYS: &[&str] = &[
    "name",
    "pattern",
    "regex",
    "case_sensitive",
    "color",
    "bold",
    "whole_line",
    "level",
    "enabled",
];

/// Parses the text of a `logview.toml`. A syntax error rejects the file; bad entries are
/// skipped and reported as warnings (German). Rules with a problem ([`LogRule::problem`]) are
/// kept (disabled by their problem) and reported too.
pub fn parse_log_view(
    src: &str,
    file: &Path,
) -> Result<(LogViewConfig, Vec<ConfigIssue>), ConfigIssue> {
    let src = crate::settings::strip_bom(src);
    let table: toml::Table = src.parse().map_err(|e: toml::de::Error| {
        let (line, column) = e.span().map_or((None, None), |s| {
            let (l, c) = line_col(src, s.start);
            (Some(l), Some(c))
        });
        ConfigIssue {
            file: file.to_path_buf(),
            line,
            column,
            message: tangram_i18n::t::config_issue::syntax_error(e.message()),
        }
    })?;
    let mut warnings = Vec::new();
    let mut warn = |line: Option<usize>, msg: Text| {
        warnings.push(ConfigIssue::at_line(file, line, msg));
    };
    for key in table
        .keys()
        .filter(|k| !["open", "rule", "level"].contains(&k.as_str()))
    {
        warn(find_key_line(src, &[key]), m::unknown_entry(key));
    }
    let mut cfg = LogViewConfig::default();

    if let Some(list) = table_list(&table, "open", src, &mut warn) {
        let lines = header_lines(src, "open");
        cfg.open.clear();
        for (i, entry) in list.iter().enumerate() {
            let line = lines.get(i).copied();
            let n = i + 1;
            let Some(t) = entry.as_table() else {
                warn(line, m::open_not_a_block(n));
                continue;
            };
            unknown_keys(
                t,
                OPEN_KEYS,
                line,
                |key| m::open_unknown_field(key, n),
                &mut warn,
            );
            let pattern = match t.get("pattern") {
                Some(toml::Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
                _ => {
                    warn(line, m::open_no_pattern(n));
                    continue;
                }
            };
            let min_size_mb = match t.get("min_size_mb") {
                None => 0,
                Some(toml::Value::Integer(v)) if *v >= 0 => *v as u64,
                Some(_) => {
                    warn(line, m::open_bad_size(n));
                    0
                }
            };
            cfg.open.push(LogOpenPattern {
                pattern,
                min_size_mb,
            });
        }
    }

    if let Some(list) = table_list(&table, "level", src, &mut warn) {
        let lines = header_lines(src, "level");
        let mut levels: Vec<LogLevelDef> = Vec::new();
        for (i, entry) in list.iter().enumerate() {
            let line = lines.get(i).copied();
            let n = i + 1;
            let Some(t) = entry.as_table() else {
                warn(line, m::level_not_a_block(n));
                continue;
            };
            unknown_keys(
                t,
                LEVEL_KEYS,
                line,
                |key| m::level_unknown_field(key, n),
                &mut warn,
            );
            let text = |key: &str| match t.get(key) {
                Some(toml::Value::String(s)) => s.trim().to_owned(),
                _ => String::new(),
            };
            let id = text("id");
            let def = if let Some(b) = LogLevelDef::builtin(&id) {
                b
            } else {
                let name = text("name");
                let mut color = text("color");
                if !is_custom_id(&id) {
                    warn(line, m::level_bad_id(n));
                    continue;
                }
                if name.is_empty() {
                    warn(line, m::level_no_name(n));
                    continue;
                }
                if !is_valid_color(&color) {
                    if !color.is_empty() {
                        warn(line, m::level_bad_color(&color, n));
                    }
                    color = "accent".to_owned();
                }
                LogLevelDef::custom(id, name, color)
            };
            if levels.iter().any(|l| l.id == def.id) {
                warn(line, m::level_duplicate(n));
                continue;
            }
            if !def.is_builtin()
                && levels.iter().filter(|l| !l.is_builtin()).count() >= MAX_CUSTOM_LEVELS
            {
                warn(line, m::level_too_many(MAX_CUSTOM_LEVELS));
                continue;
            }
            levels.push(def);
        }
        cfg.levels = complete_levels(levels);
    }

    if let Some(list) = table_list(&table, "rule", src, &mut warn) {
        let lines = header_lines(src, "rule");
        cfg.rules.clear();
        for (i, entry) in list.iter().enumerate() {
            let line = lines.get(i).copied();
            let n = i + 1;
            let Some(t) = entry.as_table() else {
                warn(line, m::rule_not_a_block(n));
                continue;
            };
            unknown_keys(
                t,
                RULE_KEYS,
                line,
                |key| m::rule_unknown_field(key, n),
                &mut warn,
            );
            let text = |key: &str| match t.get(key) {
                Some(toml::Value::String(s)) => Ok(Some(s.clone())),
                None => Ok(None),
                Some(_) => Err(m::rule_must_be_text(key, n)),
            };
            let flag = |key: &str, default: bool| match t.get(key) {
                Some(toml::Value::Boolean(b)) => Ok(*b),
                None => Ok(default),
                Some(_) => Err(m::rule_must_be_bool(key, n)),
            };
            let built = (|| -> Result<LogRule, Text> {
                let pattern = text("pattern")?.unwrap_or_default();
                let mut r = LogRule::new(text("name")?.unwrap_or_default(), pattern);
                if r.name.trim().is_empty() {
                    r.name = m::rule_numbered(n).resolve_in(Lang::En);
                } else {
                    r.name = canonical_rule_name(&r.name);
                }
                r.regex = flag("regex", false)?;
                r.case_sensitive = flag("case_sensitive", false)?;
                r.bold = flag("bold", false)?;
                r.whole_line = flag("whole_line", false)?;
                r.enabled = flag("enabled", true)?;
                if let Some(c) = text("color")? {
                    r.color = c.trim().to_owned();
                }
                if let Some(l) = text("level")? {
                    let l = l.trim();
                    if !l.is_empty() {
                        if cfg.levels.iter().any(|d| d.id == l) {
                            r.level = Some(l.to_owned());
                        } else {
                            // The rule stays, without a level: lines never end up hidden by an unknown one.
                            warn(line, m::rule_unknown_level(l, n));
                        }
                    }
                }
                Ok(r)
            })();
            match built {
                Ok(r) => {
                    if let Some(p) = r.problem() {
                        warn(line, m::rule_disabled(r.display_name(), p));
                    }
                    cfg.rules.push(r);
                }
                Err(msg) => warn(line, m::rule_skipped(msg)),
            }
        }
    }
    Ok((cfg, warnings))
}

/// The array under `key`: `None` if missing (factory defaults) or not a list (with warning).
fn table_list<'a>(
    table: &'a toml::Table,
    key: &str,
    src: &str,
    warn: &mut impl FnMut(Option<usize>, Text),
) -> Option<&'a [toml::Value]> {
    match table.get(key) {
        None => None,
        Some(toml::Value::Array(a)) => Some(a),
        Some(_) => {
            warn(find_key_line(src, &[key]), m::list_expected(key));
            None
        }
    }
}

fn unknown_keys(
    t: &toml::Table,
    known: &[&str],
    line: Option<usize>,
    message: impl Fn(&str) -> Text,
    warn: &mut impl FnMut(Option<usize>, Text),
) {
    for key in t.keys().filter(|k| !known.contains(&k.as_str())) {
        warn(line, message(key));
    }
}

/// 1-based lines of the `[[name]]` headers, in order.
fn header_lines(src: &str, name: &str) -> Vec<usize> {
    let head = format!("{name}]]");
    src.lines()
        .enumerate()
        .filter(|(_, l)| {
            let t = l.trim();
            t.starts_with("[[") && t.trim_start_matches('[').trim_end().starts_with(&head)
        })
        .map(|(i, _)| i + 1)
        .collect()
}

/// Loads `logview.toml`; a missing file gives the factory defaults.
pub fn load_log_view(paths: &Paths) -> Result<(LogViewConfig, Vec<ConfigIssue>), ConfigIssue> {
    let file = paths.log_view_file();
    if !file.is_file() {
        return Ok((LogViewConfig::default(), Vec::new()));
    }
    parse_log_view(&read_file(&file)?, &file)
}

/// TOML text of the whole configuration (header comment, patterns, rules).
pub fn log_view_to_toml(cfg: &LogViewConfig) -> String {
    let mut doc = DocumentMut::new();
    if cfg.open.is_empty() {
        doc.insert("open", Item::Value(Value::Array(Array::new())));
    }
    if cfg.rules.is_empty() {
        doc.insert("rule", Item::Value(Value::Array(Array::new())));
    }
    if !cfg.open.is_empty() {
        let mut list = ArrayOfTables::new();
        for p in &cfg.open {
            let mut t = Table::new();
            t.insert("pattern", Item::Value(Value::from(p.pattern.as_str())));
            if p.min_size_mb > 0 {
                t.insert(
                    "min_size_mb",
                    Item::Value(Value::from(p.min_size_mb.min(i64::MAX as u64) as i64)),
                );
            }
            list.push(t);
        }
        doc.insert("open", Item::ArrayOfTables(list));
    }
    if !cfg.rules.is_empty() {
        let mut list = ArrayOfTables::new();
        for r in &cfg.rules {
            let mut t = Table::new();
            t.insert("name", Item::Value(Value::from(r.name.as_str())));
            t.insert("pattern", Item::Value(Value::from(r.pattern.as_str())));
            t.insert("regex", Item::Value(Value::from(r.regex)));
            t.insert("case_sensitive", Item::Value(Value::from(r.case_sensitive)));
            t.insert("color", Item::Value(Value::from(r.color.as_str())));
            t.insert("bold", Item::Value(Value::from(r.bold)));
            t.insert("whole_line", Item::Value(Value::from(r.whole_line)));
            if let Some(l) = &r.level {
                t.insert("level", Item::Value(Value::from(l.as_str())));
            }
            t.insert("enabled", Item::Value(Value::from(r.enabled)));
            list.push(t);
        }
        doc.insert("rule", Item::ArrayOfTables(list));
    }
    // Only levels of the user or another order are written.
    if cfg.levels != default_log_levels() {
        let mut list = ArrayOfTables::new();
        for l in &cfg.levels {
            let mut t = Table::new();
            t.insert("id", Item::Value(Value::from(l.id.as_str())));
            if !l.is_builtin() {
                t.insert("name", Item::Value(Value::from(l.name.as_str())));
                t.insert("color", Item::Value(Value::from(l.color.as_str())));
            }
            list.push(t);
        }
        doc.insert("level", Item::ArrayOfTables(list));
    }
    let mut out = String::new();
    push_comment(&mut out, &m::file_header());
    format!("{out}\n{doc}")
}

/// Saves the whole configuration atomically (own comments are replaced by the header).
pub fn save_log_view(paths: &Paths, cfg: &LogViewConfig) -> Result<(), ConfigIssue> {
    let file = paths.log_view_file();
    for (i, p) in cfg.open.iter().enumerate() {
        if p.pattern.trim().is_empty() {
            return Err(ConfigIssue::new(&file, m::save_empty_pattern(i + 1)));
        }
    }
    write_atomic(&file, &log_view_to_toml(cfg)).map_err(|e| save_error(&file, m::what(), &e))
}

#[cfg(test)]
#[path = "logview_tests.rs"]
mod tests;
