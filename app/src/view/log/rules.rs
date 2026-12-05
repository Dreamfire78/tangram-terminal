//! Highlighting rules of the log view, compiled: the level of a line and the coloured spans.

use std::ops::Range;

use eframe::egui::Color32;
use regex::Regex;
use tangram_config::{LogLevel, LogRule, parse_hex_color};

use crate::palette::{AppColor, Tok};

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

struct Rule {
    re: Regex,
    style: Style,
    whole_line: bool,
    level: Option<LogLevel>,
}

/// The active rules of `logview.toml`, compiled (rules with a problem are left out).
#[derive(Default)]
pub(crate) struct RuleSet {
    rules: Vec<Rule>,
}

impl RuleSet {
    pub fn new(rules: &[LogRule]) -> Self {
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
                    level: r.level,
                })
            })
            .collect();
        Self { rules }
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
    pub fn own_level(&self, line: &str) -> Option<LogLevel> {
        let mut best: Option<(usize, LogLevel)> = None;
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

    fn factory() -> RuleSet {
        RuleSet::new(&default_log_rules())
    }

    #[test]
    fn levels_of_typical_lines() {
        let r = factory();
        let lv = |s: &str| r.own_level(s);
        assert_eq!(
            lv("2026-11-29 10:00:00 ERROR db: connection lost"),
            Some(LogLevel::Error)
        );
        assert_eq!(lv("[WARN] disk almost full"), Some(LogLevel::Warning));
        assert_eq!(lv("12:00 INFO started"), Some(LogLevel::Info));
        assert_eq!(lv("TRACE enter foo()"), Some(LogLevel::Debug));
        assert_eq!(lv("level=debug msg=x"), Some(LogLevel::Debug));
        assert_eq!(lv("FATAL out of memory"), Some(LogLevel::Error));
        assert_eq!(lv("    at com.example.Foo.bar(Foo.java:12)"), None);
        assert_eq!(lv("plain text"), None);
        // Lower case and mixed case, plus the extra level words.
        assert_eq!(lv("level=error msg=x"), Some(LogLevel::Error));
        assert_eq!(lv("Error: boom"), Some(LogLevel::Error));
        assert_eq!(lv("Severe: disk"), Some(LogLevel::Error));
        assert_eq!(lv("panic: nil map"), Some(LogLevel::Error));
        assert_eq!(lv("Critical failure"), Some(LogLevel::Error));
        assert_eq!(lv("warn: slow"), Some(LogLevel::Warning));
        assert_eq!(lv("Warning: slow"), Some(LogLevel::Warning));
        assert_eq!(lv("Notice: restart"), Some(LogLevel::Info));
        assert_eq!(lv("info: up"), Some(LogLevel::Info));
        assert_eq!(lv("Verbose output"), Some(LogLevel::Debug));
        assert_eq!(lv("trace: x"), Some(LogLevel::Debug));
        // Whole words only.
        assert_eq!(lv("errors_total 5"), None);
        assert_eq!(lv("information about notices"), None);
        assert_eq!(lv("warnings=3 debugger attached"), None);
        assert_eq!(lv("user_error_count=2 tracer"), None);
        // The first level word in the line counts, not the first rule.
        assert_eq!(lv("INFO no ERROR found in 3 files"), Some(LogLevel::Info));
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
}
