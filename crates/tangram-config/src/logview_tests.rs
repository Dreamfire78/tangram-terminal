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
    let levels: Vec<_> = cfg
        .rules
        .iter()
        .filter_map(|r| r.level.as_deref())
        .collect();
    assert_eq!(levels, BUILTIN_LEVELS);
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
    rule.level = Some("debug".into());
    rule.enabled = false;
    let cfg = LogViewConfig {
        open: vec![
            LogOpenPattern::new("*.trace", 0),
            LogOpenPattern::new("*.csv", 50),
        ],
        rules: vec![rule, LogRule::new("Plain", "a.b")],
        levels: default_log_levels(),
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
        levels: default_log_levels(),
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
    // The wrong type is skipped; the unknown level is dropped (the rule stays); the unknown colour stays (inactive).
    assert_eq!(cfg.rules.len(), 2);
    assert_eq!(cfg.rules[0].pattern, "a");
    assert_eq!(cfg.rules[0].level, None);
    assert_eq!(cfg.rules[1].pattern, "c");
    assert!(!cfg.rules[1].is_active());
    assert_eq!(cfg.rules[1].name, "Rule 3");
    assert_eq!(
        cfg.rules[1]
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
    assert_eq!(parse_hex_color("#+1+2+3"), None);
    assert_eq!(parse_hex_color("#abc"), None);
    assert_eq!(parse_hex_color(" #0a0b10"), None);
    assert_eq!(parse_hex_color("#äbcde"), None);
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
        for l in default_log_levels() {
            assert!(!l.label().resolve_in(lang).is_empty());
        }
    }
    assert!(log_color_label("#112233").is_none());
}

fn custom_cfg() -> LogViewConfig {
    let mut cfg = LogViewConfig::default();
    cfg.levels
        .insert(1, LogLevelDef::custom("c1", "Audit", "purple"));
    // An own level between the built-in ones, another one at the front.
    cfg.levels
        .insert(0, LogLevelDef::custom("c2", "Trace", "#12ab9F"));
    cfg
}

#[test]
fn factory_levels_are_not_written() {
    let text = log_view_to_toml(&LogViewConfig::default());
    assert!(!text.contains("[[level]]\n"), "{text}");
    // ... and a file without levels loads the factory levels.
    let (cfg, w) = parse("[[rule]]\nname = \"x\"\npattern = \"x\"\n");
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(cfg.levels, default_log_levels());
}

#[test]
fn own_levels_and_their_order_survive_saving() {
    let dir = TempDir::new("logview-levels");
    let paths = Paths::in_home(&dir.0);
    let mut cfg = custom_cfg();
    let mut rule = LogRule::new("Audit", "audit");
    rule.level = Some("c1".into());
    cfg.rules.push(rule);
    save_log_view(&paths, &cfg).unwrap();
    let text = std::fs::read_to_string(paths.log_view_file()).unwrap();
    assert!(text.contains("id = \"c1\""), "{text}");
    let (back, warnings) = load_log_view(&paths).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(back, cfg);
    let ids: Vec<_> = back.levels.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["c2", "error", "c1", "warning", "info", "debug"]);
}

#[test]
fn renaming_a_level_changes_neither_id_nor_rules() {
    let mut cfg = custom_cfg();
    let mut rule = LogRule::new("Audit", "audit");
    rule.level = Some("c1".into());
    cfg.rules.push(rule.clone());
    cfg.levels[2].name = "Audits".into();
    assert_eq!(cfg.levels[2].id, "c1");
    assert_eq!(cfg.rules.last(), Some(&rule));
    assert_eq!(cfg.rules_with_level("c1"), 1);
}

#[test]
fn old_files_with_an_unknown_level_keep_the_rule_without_it() {
    let (cfg, warnings) = parse("[[rule]]\nname = \"a\"\npattern = \"a\"\nlevel = \"c9\"\n");
    assert_eq!(cfg.rules.len(), 1);
    assert_eq!(cfg.rules[0].level, None);
    assert_eq!(warnings.len(), 1);
}

#[test]
fn bad_level_entries_are_skipped_with_warnings_and_builtins_are_completed() {
    let (cfg, warnings) = parse(
        "[[level]]\nid = \"info\"\n\
         [[level]]\nid = \"c1\"\nname = \"Audit\"\ncolor = \"nope\"\n\
         [[level]]\nid = \"c1\"\nname = \"Twice\"\n\
         [[level]]\nid = \"none\"\nname = \"X\"\n\
         [[level]]\nid = \"c2\"\n\
         [[level]]\nid = \"Big Id\"\nname = \"Y\"\n",
    );
    // 5 skipped or changed entries: unknown colour, duplicate, reserved id, no name, bad id.
    assert_eq!(warnings.len(), 5, "{warnings:?}");
    let ids: Vec<_> = cfg.levels.iter().map(|l| l.id.as_str()).collect();
    for b in BUILTIN_LEVELS {
        assert!(ids.contains(&b), "{b} missing: {ids:?}");
    }
    let c1 = cfg.levels.iter().find(|l| l.id == "c1").unwrap();
    assert_eq!(c1.color, "accent");
}

#[test]
fn at_most_twelve_own_levels() {
    let mut src = String::new();
    for n in 1..=14 {
        src.push_str(&format!("[[level]]\nid = \"c{n}\"\nname = \"L{n}\"\n"));
    }
    let (cfg, warnings) = parse(&src);
    assert_eq!(
        cfg.levels.iter().filter(|l| !l.is_builtin()).count(),
        MAX_CUSTOM_LEVELS
    );
    assert_eq!(warnings.len(), 2);
}

#[test]
fn deleting_a_level_keeps_its_rules_without_the_level() {
    let mut cfg = custom_cfg();
    for n in ["a", "b"] {
        let mut r = LogRule::new(n, n);
        r.level = Some("c1".into());
        cfg.rules.push(r);
    }
    assert_eq!(cfg.rules_with_level("c1"), 2);
    let before = cfg.rules.len();
    assert!(cfg.remove_level("c1"));
    assert_eq!(cfg.rules.len(), before);
    assert_eq!(cfg.rules_with_level("c1"), 0);
    assert!(cfg.levels.iter().all(|l| l.id != "c1"));
    // built-in or unknown: nothing happens
    assert!(!cfg.remove_level("error"));
    assert!(!cfg.remove_level("c9"));
}

#[test]
fn names_must_be_new_and_not_empty() {
    let cfg = custom_cfg();
    assert!(cfg.level_name_problem("  ", None).is_some());
    assert!(cfg.level_name_problem("audit", None).is_some());
    assert!(cfg.level_name_problem("Audit", Some("c1")).is_none());
    assert!(cfg.level_name_problem("Audit", Some("c2")).is_some());
    // the built-in names count in both languages
    assert!(cfg.level_name_problem("error", None).is_some());
    assert!(cfg.level_name_problem("Fehler", None).is_some());
    assert!(cfg.level_name_problem("Fatal", None).is_none());
}

#[test]
fn words_make_a_rule_that_wins_against_the_built_in_one() {
    let level = LogLevelDef::custom("c1", "Fatal", "orange");
    assert!(level_words_rule(&level, " , ").is_none());
    let rule = level_words_rule(&level, "fatal, [KO] ,a.b").unwrap();
    assert!(rule.problem().is_none(), "{:?}", rule.problem());
    assert_eq!(rule.level.as_deref(), Some("c1"));
    assert_eq!(rule.color, "orange");
    let re = rule.compile().unwrap();
    assert!(re.is_match("a FATAL b"));
    assert!(re.is_match("x [ko] y"));
    assert!(re.is_match("x a.b y"));
    assert!(!re.is_match("x axb y"), "dot is plain text");
    assert!(!re.is_match("unfatalistic"), "whole words only");
    // goes before the first rule with a level (the built-in ones), after rules without one
    let mut rules = default_log_rules();
    insert_level_rule(&mut rules, rule);
    assert_eq!(rules[0].level.as_deref(), Some("c1"));
    let mut plain = vec![LogRule::new("p", "p")];
    insert_level_rule(&mut plain, level_words_rule(&level, "x").unwrap());
    assert_eq!(plain[1].level.as_deref(), Some("c1"));
}

#[test]
fn new_ids_are_not_given_twice_and_old_ones_stay_valid() {
    let mut cfg = LogViewConfig::default();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..200 {
        let id = new_level_id(&cfg.levels);
        assert!(is_custom_id(&id), "{id}");
        assert!(seen.insert(id.clone()), "{id} given twice");
        cfg.levels
            .push(LogLevelDef::custom(id.clone(), "x", "accent"));
        // deleted at once: the id still is not given again
        cfg.remove_level(&id);
    }
    // ids of earlier versions (c1, c2, ...) load as before
    let (c, w) = parse("[[level]]\nid = \"c1\"\nname = \"A\"\n");
    assert!(w.is_empty(), "{w:?}");
    assert!(c.levels.iter().any(|l| l.id == "c1"));
}
