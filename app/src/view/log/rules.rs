//! Highlighting rules of the log view, compiled: the level of a line and the coloured spans.

use std::ops::Range;

use eframe::egui::Color32;
use regex::Regex;
use tangram_config::{
    LogLevelDef, LogRule, MAX_CUSTOM_LEVELS, default_log_levels, parse_hex_color,
};
use tangram_i18n::Text;

use crate::palette::{AppColor, Tok};
use crate::view::ui;

/// A colour of a rule: a colour of the app design (fits dark and light) or a fixed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogColor {
    Palette(AppColor),
    Rgb([u8; 3]),
}

impl LogColor {
    /// The colour of a rule's `color` value (unknown names: the normal text colour).
    pub fn parse(name: &str) -> Self {
        let token = match name {
            "error" => AppColor::ErrorText,
            "warning" => AppColor::WarnText,
            "ok" => AppColor::OkText,
            "info" => AppColor::ChipInfo,
            "accent" => AppColor::Accent,
            "purple" => AppColor::ChipSsh,
            "cyan" => AppColor::ChipWsl,
            "orange" => AppColor::ChipFiles,
            "strong" => AppColor::TextStrong,
            "secondary" => AppColor::TextSecondary,
            "muted" => AppColor::TextMuted,
            other => {
                return parse_hex_color(other).map_or(Self::Palette(AppColor::Text), LogColor::Rgb);
            }
        };
        Self::Palette(token)
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Palette(c) => Tok(c).c(),
            Self::Rgb([r, g, b]) => Color32::from_rgb(r, g, b),
        }
    }
}

/// A style of a part of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Style {
    pub color: LogColor,
    pub bold: bool,
}

/// A coloured part of a line (byte range).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Span {
    pub range: Range<usize>,
    pub style: Style,
}

/// How a line is drawn: the colour of the whole line (a `whole_line` rule) and the spans of
/// the matches on top.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LineStyle {
    pub line: Option<Style>,
    pub spans: Vec<Span>,
}

/// Most levels: the four built-in ones and the ones of the user.
pub(crate) const MAX_LEVELS: usize = 4 + MAX_CUSTOM_LEVELS;

/// The colour of a level (stripe at the left, buttons of the filter bar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LevelColor {
    Error,
    Warning,
    Info,
    Debug,
    Own(LogColor),
}

/// A level as the view uses it: the lines carry its position in [`RuleSet::levels`] (the order of the buttons).
pub(crate) struct LevelInfo {
    pub id: String,
    pub label: Text,
    color: LevelColor,
}

impl LevelInfo {
    fn new(def: &LogLevelDef) -> Self {
        let color = match def.id.as_str() {
            "error" => LevelColor::Error,
            "warning" => LevelColor::Warning,
            "info" => LevelColor::Info,
            "debug" => LevelColor::Debug,
            _ => LevelColor::Own(LogColor::parse(&def.color)),
        };
        Self {
            id: def.id.clone(),
            label: def.label(),
            color,
        }
    }

    pub fn color(&self) -> Color32 {
        match self.color {
            LevelColor::Error => ui::ERROR.c(),
            LevelColor::Warning => ui::WARN.c(),
            LevelColor::Info => Tok(AppColor::ChipInfo).c(),
            LevelColor::Debug => ui::MUTED.c(),
            LevelColor::Own(c) => c.color(),
        }
    }
}

struct Rule {
    re: Regex,
    style: Style,
    whole_line: bool,
    /// Position of the level in the list of levels.
    level: Option<u8>,
}

/// The active rules of `logview.toml`, compiled (rules with a problem are left out), and the levels.
pub(crate) struct RuleSet {
    rules: Vec<Rule>,
    levels: Vec<LevelInfo>,
}

impl Default for RuleSet {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl RuleSet {
    /// With the built-in levels only.
    pub fn new(rules: &[LogRule]) -> Self {
        Self::with_levels(rules, &default_log_levels())
    }

    /// `levels` in the order of the buttons; a rule with a level that is not in the list has none.
    pub fn with_levels(rules: &[LogRule], levels: &[LogLevelDef]) -> Self {
        let levels: Vec<LevelInfo> = levels.iter().take(MAX_LEVELS).map(LevelInfo::new).collect();
        let rules = rules
            .iter()
            .filter(|r| r.is_active())
            .filter_map(|r| {
                Some(Rule {
                    re: r.compile().ok()?,
                    style: Style {
                        color: LogColor::parse(&r.color),
                        bold: r.bold,
                    },
                    whole_line: r.whole_line,
                    level: r.level.as_deref().and_then(|id| {
                        levels
                            .iter()
                            .position(|l| l.id == id)
                            .and_then(|i| u8::try_from(i).ok())
                    }),
                })
            })
            .collect();
        Self { rules, levels }
    }

    /// The levels in the order of the buttons.
    pub fn levels(&self) -> &[LevelInfo] {
        &self.levels
    }

    /// The colour of a slot of the filter (a level or "no level").
    pub fn slot_color(&self, slot: usize) -> Color32 {
        self.levels
            .get(slot)
            .map_or_else(|| ui::DIM.c(), LevelInfo::color)
    }

    /// The range a rule colours in a match: the first capture group if the pattern has one
    /// and it took part, otherwise the whole match.
    fn target(re: &Regex, line: &str, from: usize) -> Option<(Range<usize>, usize)> {
        if re.captures_len() > 1 {
            let caps = re.captures_at(line, from)?;
            let all = caps.get(0)?;
            let r = caps.get(1).map_or(all.range(), |g| g.range());
            Some((r, all.end().max(all.start() + 1)))
        } else {
            let m = re.find_at(line, from)?;
            Some((m.range(), m.end().max(m.start() + 1)))
        }
    }

    /// The level of a line by itself: of the level rule whose match starts first in the line
    /// (on the same position the earlier rule wins). `None`: no level rule matches.
    pub fn own_level(&self, line: &str) -> Option<u8> {
        let mut best: Option<(usize, u8)> = None;
        for r in &self.rules {
            let Some(level) = r.level else { continue };
            if let Some(m) = r.re.find(line)
                && best.is_none_or(|(at, _)| m.start() < at)
            {
                best = Some((m.start(), level));
            }
        }
        best.map(|(_, l)| l)
    }

    /// Colours of a line. Overlapping matches: the earlier rule wins.
    pub fn style(&self, line: &str) -> LineStyle {
        let mut out = LineStyle::default();
        if line.is_empty() {
            return out;
        }
        // Owner rule per byte (earlier rules are painted last, so they win).
        let mut owner: Vec<u16> = Vec::new();
        for (i, r) in self.rules.iter().enumerate().rev() {
            if r.whole_line {
                continue;
            }
            let mut from = 0;
            while from <= line.len() {
                let Some((range, next)) = Self::target(&r.re, line, from) else {
                    break;
                };
                if !range.is_empty() {
                    if owner.is_empty() {
                        owner = vec![u16::MAX; line.len()];
                    }
                    for o in &mut owner[range] {
                        *o = i as u16;
                    }
                }
                from = next;
                while from < line.len() && !line.is_char_boundary(from) {
                    from += 1;
                }
            }
        }
        // Whole-line colour: the first (earliest) whole-line rule that matches.
        if let Some(r) = self
            .rules
            .iter()
            .find(|r| r.whole_line && r.re.is_match(line))
        {
            out.line = Some(r.style);
        }
        let mut i = 0;
        while i < owner.len() {
            let o = owner[i];
            let mut j = i + 1;
            while j < owner.len() && owner[j] == o {
                j += 1;
            }
            if o != u16::MAX {
                out.spans.push(Span {
                    range: i..j,
                    style: self.rules[o as usize].style,
                });
            }
            i = j;
        }
        out
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_config::default_log_rules;

    const ERROR: u8 = 0;
    const WARNING: u8 = 1;
    const INFO: u8 = 2;
    const DEBUG: u8 = 3;

    fn factory() -> RuleSet {
        RuleSet::new(&default_log_rules())
    }

    #[test]
    fn levels_of_typical_lines() {
        let r = factory();
        let lv = |s: &str| r.own_level(s);
        assert_eq!(
            lv("2026-11-29 10:00:00 ERROR db: connection lost"),
            Some(ERROR)
        );
        assert_eq!(lv("[WARN] disk almost full"), Some(WARNING));
        assert_eq!(lv("12:00 INFO started"), Some(INFO));
        assert_eq!(lv("TRACE enter foo()"), Some(DEBUG));
        assert_eq!(lv("level=debug msg=x"), Some(DEBUG));
        assert_eq!(lv("FATAL out of memory"), Some(ERROR));
        assert_eq!(lv("    at com.example.Foo.bar(Foo.java:12)"), None);
        assert_eq!(lv("plain text"), None);
        // Lower case and mixed case, plus the extra level words.
        assert_eq!(lv("level=error msg=x"), Some(ERROR));
        assert_eq!(lv("Error: boom"), Some(ERROR));
        assert_eq!(lv("Severe: disk"), Some(ERROR));
        assert_eq!(lv("panic: nil map"), Some(ERROR));
        assert_eq!(lv("Critical failure"), Some(ERROR));
        assert_eq!(lv("warn: slow"), Some(WARNING));
        assert_eq!(lv("Warning: slow"), Some(WARNING));
        assert_eq!(lv("Notice: restart"), Some(INFO));
        assert_eq!(lv("info: up"), Some(INFO));
        assert_eq!(lv("Verbose output"), Some(DEBUG));
        assert_eq!(lv("trace: x"), Some(DEBUG));
        // Whole words only.
        assert_eq!(lv("errors_total 5"), None);
        assert_eq!(lv("information about notices"), None);
        assert_eq!(lv("warnings=3 debugger attached"), None);
        assert_eq!(lv("user_error_count=2 tracer"), None);
        // The first level word in the line counts, not the first rule.
        assert_eq!(lv("INFO no ERROR found in 3 files"), Some(INFO));
        // Words that only contain a level word do not count.
        assert_eq!(lv("INFORMATION_SCHEMA ERRORS"), None);
    }

    #[test]
    fn spans_and_precedence() {
        let rules = vec![
            LogRule {
                color: "error".into(),
                ..LogRule::new("a", "ERROR")
            },
            LogRule {
                color: "muted".into(),
                bold: true,
                ..LogRule::new("b", "ERROR 42")
            },
        ];
        let r = RuleSet::new(&rules);
        let st = r.style("x ERROR 42 ERROR");
        assert_eq!(st.line, None);
        let ranges: Vec<_> = st.spans.iter().map(|s| s.range.clone()).collect();
        // "ERROR" (rule a wins) then " 42" (rule b), then the second "ERROR".
        assert_eq!(ranges, [2..7, 7..10, 11..16]);
        assert_eq!(
            st.spans[0].style.color,
            LogColor::Palette(AppColor::ErrorText)
        );
        assert!(st.spans[1].style.bold);
    }

    #[test]
    fn whole_line_and_capture_group() {
        let rules = vec![
            LogRule {
                whole_line: true,
                color: "#102030".into(),
                ..LogRule::new("w", "panic")
            },
            LogRule {
                regex: true,
                ..LogRule::new("g", r"status=(\d+)")
            },
        ];
        let r = RuleSet::new(&rules);
        let st = r.style("thread panic status=503");
        assert_eq!(st.line.map(|s| s.color), Some(LogColor::Rgb([16, 32, 48])));
        assert_eq!(st.spans.len(), 1);
        assert_eq!(st.spans[0].range, 20..23, "only the group is coloured");
    }

    #[test]
    fn http_codes_and_inactive_rules() {
        let r = factory();
        let st = r.style(r#"1.2.3.4 - - "GET / HTTP/1.1" 503 12"#);
        let texts: Vec<&str> = st
            .spans
            .iter()
            .map(|s| &r#"1.2.3.4 - - "GET / HTTP/1.1" 503 12"#[s.range.clone()])
            .collect();
        assert!(texts.contains(&"503"), "{texts:?}");
        assert!(texts.contains(&"1.2.3.4"), "{texts:?}");
        let bad = vec![LogRule {
            regex: true,
            ..LogRule::new("bad", "(")
        }];
        assert!(RuleSet::new(&bad).is_empty());
        let off = vec![LogRule {
            enabled: false,
            ..LogRule::new("off", "x")
        }];
        assert!(RuleSet::new(&off).is_empty());
    }

    #[test]
    fn empty_matches_do_not_loop() {
        let rules = vec![LogRule {
            regex: true,
            ..LogRule::new("e", "x*")
        }];
        let st = RuleSet::new(&rules).style("äbxxc");
        assert_eq!(st.spans.len(), 1);
        assert_eq!(st.spans[0].range, 3..5);
    }

    fn with_own(words: &str, own_first: bool) -> RuleSet {
        let mut levels = default_log_levels();
        let own = LogLevelDef::custom("c1", "Fatal", "orange");
        if own_first {
            levels.insert(0, own.clone());
        } else {
            levels.push(own.clone());
        }
        let mut rules = default_log_rules();
        tangram_config::insert_level_rule(
            &mut rules,
            tangram_config::level_words_rule(&own, words).unwrap(),
        );
        RuleSet::with_levels(&rules, &levels)
    }

    #[test]
    fn a_level_of_the_user_wins_against_the_built_in_rule() {
        // FATAL is a word of the built-in error rule too.
        let r = with_own("fatal, audit", false);
        assert_eq!(r.own_level("12:00 FATAL out of memory"), Some(4));
        assert_eq!(r.own_level("Audit: user logged in"), Some(4));
        assert_eq!(r.own_level("12:00 ERROR boom"), Some(ERROR));
        // the slot is the position in the list: the order of the buttons
        let r = with_own("fatal", true);
        assert_eq!(r.own_level("FATAL x"), Some(0));
        assert_eq!(r.own_level("ERROR x"), Some(1));
        assert_eq!(r.levels().len(), 5);
        assert_eq!(r.levels()[0].id, "c1");
    }

    #[test]
    fn a_rule_with_an_unknown_level_sets_none() {
        let mut rule = LogRule::new("x", "xyz");
        rule.level = Some("c7".into());
        let r = RuleSet::new(&[rule]);
        assert_eq!(r.own_level("xyz"), None);
    }
}
