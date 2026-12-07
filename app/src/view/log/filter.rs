//! The filter of the log view, compiled: levels, "show if it matches", "hide if it matches",
//! lines of context.

use regex::Regex;
use tangram_config::{LogLevel, build_regex};
use tangram_i18n::{Text, t};
use tangram_layout::{LogFilter, LogPattern};
use tangram_proto::pipe::Channel;

/// Filter slots: the four levels and "no level".
pub(crate) const SLOTS: usize = 5;
/// Slot of lines without a level.
pub(crate) const NO_LEVEL: usize = 4;
/// Most lines of context.
pub(crate) const MAX_CONTEXT: u8 = 10;

/// Slot of a level (also the index of the level counters).
pub(crate) fn slot(level: Option<LogLevel>) -> usize {
    match level {
        Some(LogLevel::Error) => 0,
        Some(LogLevel::Warning) => 1,
        Some(LogLevel::Info) => 2,
        Some(LogLevel::Debug) => 3,
        None => NO_LEVEL,
    }
}

/// Name of a slot in the session (`LogFilter::hidden_levels`).
pub(crate) fn slot_name(s: usize) -> &'static str {
    match s {
        0 => "error",
        1 => "warning",
        2 => "info",
        3 => "debug",
        _ => "none",
    }
}

/// Label of a slot.
pub(crate) fn slot_label(s: usize) -> Text {
    match s {
        0 => t::log::level_error(),
        1 => t::log::level_warning(),
        2 => t::log::level_info(),
        3 => t::log::level_debug(),
        _ => t::log::level_none(),
    }
}

/// A compiled filter.
#[derive(Debug, Clone, Default)]
pub(crate) struct Filter {
    pub hidden: [bool; SLOTS],
    pub show: Option<Regex>,
    pub hide: Option<Regex>,
    pub context: usize,
    /// Output channels switched off (output stream of a command: standard output, standard error).
    pub hidden_channels: [bool; 2],
}

/// Errors of the two pattern fields (shown at the field; the filter keeps its old state).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FilterErrors {
    pub show: Option<String>,
    pub hide: Option<String>,
}

fn compile(p: &LogPattern) -> Result<Option<Regex>, String> {
    if p.text.is_empty() {
        return Ok(None);
    }
    build_regex(&p.text, p.regex, p.case_sensitive).map(Some)
}

impl Filter {
    /// Compiles the filter of the session; `Err` if a pattern is not a valid regex.
    pub fn new(spec: &LogFilter) -> Result<Self, FilterErrors> {
        let show = compile(&spec.show);
        let hide = compile(&spec.hide);
        let (show, hide) = match (show, hide) {
            (Ok(s), Ok(h)) => (s, h),
            (s, h) => {
                return Err(FilterErrors {
                    show: s.err(),
                    hide: h.err(),
                });
            }
        };
        let mut hidden = [false; SLOTS];
        for (i, h) in hidden.iter_mut().enumerate() {
            *h = spec.hidden_levels.iter().any(|n| n == slot_name(i));
        }
        Ok(Self {
            hidden,
            show,
            hide,
            context: usize::from(spec.context.min(MAX_CONTEXT)),
            hidden_channels: [false; 2],
        })
    }

    /// Whether the filter hides anything at all.
    pub fn is_active(&self) -> bool {
        self.hidden.iter().any(|h| *h)
            || self.hidden_channels.iter().any(|h| *h)
            || self.show.is_some()
            || self.hide.is_some()
    }

    /// Whether a line of an output channel passes (before context): its channel is shown and
    /// [`matches`](Self::matches). Markers always pass.
    pub fn passes(
        &self,
        text: &str,
        level: Option<LogLevel>,
        channel: Option<Channel>,
        marker: bool,
    ) -> bool {
        if marker {
            return true;
        }
        let shown = match channel {
            Some(Channel::Out) => !self.hidden_channels[0],
            Some(Channel::Err) => !self.hidden_channels[1],
            None => true,
        };
        shown && self.matches(text, level, false)
    }

    /// Whether a line passes (before context). Markers always pass.
    pub fn matches(&self, text: &str, level: Option<LogLevel>, marker: bool) -> bool {
        if marker {
            return true;
        }
        !self.hidden[slot(level)]
            && self.show.as_ref().is_none_or(|r| r.is_match(text))
            && !self.hide.as_ref().is_some_and(|r| r.is_match(text))
    }
}

/// Indices of the shown lines: every hit and `context` lines before and after it.
pub(crate) fn visible(hits: &[bool], context: usize) -> Vec<usize> {
    let mut out = Vec::new();
    // First index not yet emitted.
    let mut next = 0usize;
    for (i, &h) in hits.iter().enumerate() {
        if !h {
            continue;
        }
        let from = i.saturating_sub(context).max(next);
        let to = (i + context + 1).min(hits.len());
        out.extend(from..to);
        next = next.max(to);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(show: &str, hide: &str) -> LogFilter {
        LogFilter {
            show: LogPattern {
                text: show.into(),
                ..Default::default()
            },
            hide: LogPattern {
                text: hide.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn show_hide_and_levels() {
        let f = Filter::new(&spec("get", "/health")).unwrap();
        assert!(f.is_active());
        assert!(
            f.matches("GET /index", None, false),
            "case-insensitive by default"
        );
        assert!(!f.matches("GET /health", None, false));
        assert!(!f.matches("POST /x", None, false));
        assert!(f.matches("anything", None, true), "markers always show");

        let mut s = LogFilter::default();
        assert!(!Filter::new(&s).unwrap().is_active());
        s.hidden_levels = vec!["debug".into(), "none".into()];
        let f = Filter::new(&s).unwrap();
        assert!(f.matches("x", Some(LogLevel::Error), false));
        assert!(!f.matches("x", Some(LogLevel::Debug), false));
        assert!(!f.matches("x", None, false));
    }

    #[test]
    fn output_channels_can_be_switched_off() {
        let mut f = Filter::new(&LogFilter::default()).unwrap();
        assert!(!f.is_active());
        f.hidden_channels = [false, true];
        assert!(f.is_active());
        assert!(f.passes("a", None, Some(Channel::Out), false));
        assert!(!f.passes("b", None, Some(Channel::Err), false));
        // Lines of a file have no channel; markers always show.
        assert!(f.passes("c", None, None, false));
        assert!(f.passes("end", None, Some(Channel::Err), true));
    }

    #[test]
    fn invalid_regex_is_reported_per_field() {
        let mut s = spec("(", "ok");
        s.show.regex = true;
        let e = Filter::new(&s).unwrap_err();
        assert!(e.show.is_some());
        assert!(e.hide.is_none());
        s.show.regex = false;
        assert!(Filter::new(&s).is_ok(), "plain text is escaped");
    }

    #[test]
    fn context_merges_ranges() {
        let h = [
            false, false, true, false, false, false, true, false, false, false,
        ];
        assert_eq!(visible(&h, 0), [2, 6]);
        assert_eq!(visible(&h, 1), [1, 2, 3, 5, 6, 7]);
        assert_eq!(visible(&h, 2), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(visible(&[true, true], 5), [0, 1]);
        assert!(visible(&[false; 4], 3).is_empty());
        let mut s = LogFilter {
            context: 99,
            ..Default::default()
        };
        assert_eq!(Filter::new(&s).unwrap().context, 10);
        s.context = 3;
        assert_eq!(Filter::new(&s).unwrap().context, 3);
    }
}
