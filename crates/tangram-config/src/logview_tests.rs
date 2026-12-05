use super::*;
use crate::paths::testutil::TempDir;

fn parse(src: &str) -> (LogViewConfig, Vec<ConfigIssue>) {
    parse_log_view(src, Path::new("logview.toml")).unwrap()
}

#[test]
fn missing_file_gives_the_factory_defaults() {
    let dir = TempDir::new("logview-default");
    let paths = Paths::in_home(&dir.0);
    let (cfg, warnings) = load_log_view(&paths).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(cfg, LogViewConfig::default());
    for r in &cfg.rules {
        assert!(r.problem().is_none(), "factory rule {} is broken", r.name);
    }
    let levels: Vec<_> = cfg.rules.iter().filter_map(|r| r.level).collect();
    assert_eq!(levels, LogLevel::ALL);
}

#[test]
fn file_patterns() {
    let cfg = LogViewConfig::default();
    assert!(cfg.is_log_file("app.log", 0));
    assert!(cfg.is_log_file("APP.LOG", 0));
    assert!(cfg.is_log_file("app.log.1", 0));
    assert!(cfg.is_log_file("app.log.12", 0));
    assert!(!cfg.is_log_file("app.log.x", 0));
    assert!(!cfg.is_log_file("app.log.", 0));
    assert!(cfg.is_log_file("build.out", 5));
    assert!(cfg.is_log_file("build.err", 5));
    assert!(!cfg.is_log_file("notes.txt", 9 * 1024 * 1024));
    assert!(cfg.is_log_file("notes.txt", 10 * 1024 * 1024));
    assert!(!cfg.is_log_file("main.rs", u64::MAX));
    assert!(glob_match("a?c", "abc"));
    assert!(!glob_match("a?c", "ac"));
    assert!(glob_match("*", ""));
    assert!(glob_match("x#y", "x123y"));
}

#[test]
fn round_trip_keeps_everything() {
    let dir = TempDir::new("logview-roundtrip");
    let paths = Paths::in_home(&dir.0);
    let mut rule = LogRule::new("Health \"check\"", r"GET /health\b");
    rule.regex = true;
    rule.case_sensitive = true;
    rule.color = "#12ab9F".into();
    rule.bold = true;
    rule.whole_line = true;
    rule.level = Some(LogLevel::Debug);
    rule.enabled = false;
    let cfg = LogViewConfig {
        open: vec![
            LogOpenPattern::new("*.trace", 0),
            LogOpenPattern::new("*.csv", 50),
        ],
        rules: vec![rule, LogRule::new("Plain", "a.b")],
    };
    save_log_view(&paths, &cfg).unwrap();
    let (back, warnings) = load_log_view(&paths).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(back, cfg);
}

#[test]
fn empty_lists_stay_empty() {
    let dir = TempDir::new("logview-empty");
    let paths = Paths::in_home(&dir.0);
    let cfg = LogViewConfig {
        open: Vec::new(),
        rules: Vec::new(),
    };
    save_log_view(&paths, &cfg).unwrap();
    let (back, warnings) = load_log_view(&paths).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(back, cfg);
    // Only rules given: the patterns are the factory ones.
    let (c, _) = parse("[[rule]]\nname = \"x\"\npattern = \"x\"\n");
    assert_eq!(c.open, default_log_patterns());
    assert_eq!(c.rules.len(), 1);
}

#[test]
fn invalid_regex_disables_the_rule_with_a_hint() {
    let (cfg, warnings) = parse(
        "[[rule]]\nname = \"kaputt\"\npattern = \"(unclosed\"\nregex = true\n\n\
         [[rule]]\nname = \"gut\"\npattern = \"(unclosed\"\n",
    );
    assert_eq!(cfg.rules.len(), 2);
    assert!(!cfg.rules[0].is_active());
    let problem = cfg.rules[0].problem().unwrap();
    assert!(
        problem
            .resolve_in(tangram_i18n::Lang::De)
            .starts_with("Ungültiger regulärer Ausdruck: ")
    );
    assert!(
        problem
            .resolve_in(tangram_i18n::Lang::En)
            .starts_with("Invalid regular expression: ")
    );
    assert!(cfg.rules[1].is_active(), "plain text is escaped");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].line, Some(1));
    assert!(
        warnings[0]
            .message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("kaputt")
    );
}

#[test]
fn bad_entries_are_skipped_with_warnings() {
    let (cfg, warnings) = parse(
        "extra = 1\n\
         [[open]]\nmin_size_mb = 3\n\
         [[open]]\npattern = \"*.x\"\nmin_size_mb = -1\nfoo = 2\n\
         [[rule]]\npattern = \"a\"\nlevel = \"loud\"\n\
         [[rule]]\npattern = \"b\"\nbold = \"yes\"\n\
         [[rule]]\npattern = \"c\"\ncolor = \"pink\"\n",
    );
    assert_eq!(cfg.open, vec![LogOpenPattern::new("*.x", 0)]);
    // Unknown level and wrong type are skipped; the unknown colour stays (inactive).
    assert_eq!(cfg.rules.len(), 1);
    assert_eq!(cfg.rules[0].pattern, "c");
    assert!(!cfg.rules[0].is_active());
    assert_eq!(cfg.rules[0].name, "Rule 3");
    assert_eq!(
        cfg.rules[0]
            .display_name()
            .resolve_in(tangram_i18n::Lang::De),
        "Regel 3"
    );
    let text: Vec<String> = warnings
        .iter()
        .map(|w| w.message.resolve_in(tangram_i18n::Lang::De))
        .collect();
    assert_eq!(warnings.len(), 7, "{text:#?}");
}

#[test]
fn syntax_errors_reject_the_file() {
    let e = parse_log_view("[[rule]\n", Path::new("logview.toml")).unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .starts_with("Syntaxfehler")
    );
    assert_eq!(e.line, Some(1));
}

#[test]
fn colors_and_regexes() {
    assert!(is_valid_color("error"));
    assert!(is_valid_color("#00ff7F"));
    assert!(!is_valid_color("#00ff7"));
    assert!(!is_valid_color("red"));
    assert_eq!(parse_hex_color("#0a0B10"), Some([10, 11, 16]));
    let r = build_regex("a.b", false, false).unwrap();
    assert!(r.is_match("A.B"));
    assert!(!r.is_match("axb"));
    assert!(build_regex("(", true, true).is_err());
}

#[test]
fn factory_rule_names_follow_the_language_and_old_german_names_are_recognized() {
    use tangram_i18n::Lang;
    let rules = default_log_rules();
    assert_eq!(rules[0].name, "Level: error");
    assert_eq!(rules[0].display_name().resolve_in(Lang::De), "Stufe Fehler");
    assert_eq!(rules[0].display_name().resolve_in(Lang::En), "Level: error");
    assert_eq!(
        rules[8].display_name().resolve_in(Lang::De),
        "Ausnahme / Stacktrace"
    );
    // A file written by an earlier version (German names) loads as the factory rules again.
    let old = "[[rule]]
name = \"Stufe Fehler\"
pattern = \"x\"

[[rule]]
name = \"Meine Regel\"
pattern = \"y\"
";
    let (cfg, _) = parse(old);
    assert_eq!(cfg.rules[0].name, "Level: error");
    assert_eq!(cfg.rules[1].name, "Meine Regel");
    assert_eq!(
        cfg.rules[1].display_name().resolve_in(Lang::En),
        "Meine Regel"
    );
    // The saved file of a factory configuration is the same in every language but the comment.
    let en = tangram_i18n::with_language(Lang::En, || log_view_to_toml(&LogViewConfig::default()));
    let de = tangram_i18n::with_language(Lang::De, || log_view_to_toml(&LogViewConfig::default()));
    assert!(en.starts_with("# Log view of Tangram Terminal"));
    assert!(de.starts_with("# Log-Ansicht von Tangram Terminal"));
    assert!(en.contains("name = \"Level: error\""));
    assert!(de.contains("name = \"Level: error\""));
    for lang in [Lang::En, Lang::De] {
        for c in LOG_COLORS {
            assert!(
                !log_color_label(c).unwrap().resolve_in(lang).is_empty(),
                "{c}"
            );
        }
        for l in LogLevel::ALL {
            assert!(!l.label().resolve_in(lang).is_empty());
        }
    }
    assert!(log_color_label("#112233").is_none());
}
