use super::*;
use crate::paths::testutil::TempDir;

fn parse(src: &str) -> (Vec<WidgetDef>, Vec<ConfigIssue>) {
    parse_widgets(src, Path::new("widgets.toml")).unwrap()
}

#[test]
fn missing_file_gives_the_default_widgets() {
    let dir = TempDir::new("widgets-default");
    let paths = Paths::in_home(&dir.0);
    let (w, warnings) = load_widgets(&paths, false).unwrap();
    assert!(warnings.is_empty());
    let kinds: Vec<_> = w.iter().map(|w| w.kind).collect();
    assert_eq!(
        kinds,
        [
            WidgetKind::Terminal,
            WidgetKind::Directory,
            WidgetKind::Connections,
            WidgetKind::System,
            WidgetKind::Processes,
            WidgetKind::Multiexec,
            WidgetKind::Settings
        ]
    );
    assert_eq!(w, default_widgets());
    for d in &w {
        // The icons of the first version; some kinds have a newer one.
        if let Some(icon) = match d.kind {
            WidgetKind::Multiexec => Some("code-fork"),
            WidgetKind::Directory => Some("folder-open"),
            WidgetKind::System => Some("chart-line"),
            _ => None,
        } {
            assert_eq!(d.icon, icon);
        } else {
            assert!(WIDGET_ICONS.contains(&d.icon.as_str()), "{d:?}");
        }
        // no label of its own: the default name of the kind is drawn, in the language of the user
        assert!(d.label.is_empty());
        for lang in [tangram_i18n::Lang::En, tangram_i18n::Lang::De] {
            assert!(!d.display_label().resolve_in(lang).is_empty());
        }
    }
    assert_eq!(WIDGET_ICONS.len(), 12);
}

#[test]
fn round_trip_keeps_order_and_all_fields() {
    let dir = TempDir::new("widgets-roundtrip");
    let paths = Paths::in_home(&dir.0);
    let list = vec![
        WidgetDef {
            kind: WidgetKind::Terminal,
            label: "Build-Server \"1\"".into(),
            icon: "server".into(),
            profile: Some("pwsh".into()),
            connection: Some("build".into()),
            target: WidgetTarget::Local,
            command: None,
            cwd: Some("C:\\work\\x".into()),
            pick_connection: false,
        },
        WidgetDef {
            kind: WidgetKind::Command,
            label: "Top".into(),
            icon: "chart".into(),
            profile: None,
            connection: Some("web".into()),
            target: WidgetTarget::Local,
            command: Some("htop".into()),
            cwd: None,
            pick_connection: true,
        },
        WidgetDef::new(WidgetKind::Settings),
        WidgetDef::new(WidgetKind::Connections),
    ];
    tangram_i18n::with_language(tangram_i18n::Lang::De, || save_widgets(&paths, &list)).unwrap();
    let text = std::fs::read_to_string(paths.widgets_file()).unwrap();
    assert!(text.starts_with("# Widgets der Seitenleiste"));
    assert!(!paths.config_dir.join("widgets.toml.tmp").exists());
    let (back, warnings) = load_widgets(&paths, false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(back, list);
    // an empty list is a valid, empty sidebar
    save_widgets(&paths, &[]).unwrap();
    assert_eq!(load_widgets(&paths, false).unwrap().0, vec![]);
}

#[test]
fn bad_entries_are_skipped_with_warnings() {
    let src = r#"
bogus = 1

[[widget]]
kind = "terminal"
label = "Gut"

[[widget]]
kind = "hologram"

[[widget]]
label = "ohne Art"

[[widget]]
kind = "command"
label = "ohne Befehl"

[[widget]]
kind = "settings"
icon = "house"
farbe = "rot"

[[widget]]
kind = "terminal"
label = 5

[[widget]]
kind = "command"
command = "htop -d 5"
"#;
    let (w, warnings) = parse(src);
    let labels: Vec<_> = w.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["Gut", "", "htop -d 5"]);
    assert_eq!(
        w[1].display_label().resolve_in(tangram_i18n::Lang::De),
        "Einstellungen"
    );
    assert_eq!(
        w[1].display_label().resolve_in(tangram_i18n::Lang::En),
        "Settings"
    );
    assert_eq!(w[1].icon, "house"); // any non-empty name is passed on to the app
    let text: Vec<String> = warnings
        .iter()
        .map(|i| i.message.resolve_in(tangram_i18n::Lang::De).clone())
        .collect();
    let has = |needle: &str| text.iter().any(|m| m.contains(needle));
    assert!(has("Unbekannter Eintrag `bogus`"), "{text:?}");
    assert!(has("unbekannte Art „hologram“"));
    assert!(has("`kind` fehlt"));
    assert!(has("braucht `command`"));
    assert!(has("unbekanntes Feld `farbe`"));
    assert!(has("`label` muss ein Text sein"));
    // warnings point at the widget's header line
    let w_hologram = warnings
        .iter()
        .find(|i| {
            i.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("hologram")
        })
        .unwrap();
    assert_eq!(w_hologram.line, Some(8));
}

#[test]
fn syntax_errors_reject_the_file() {
    let e = parse_widgets("[[widget]]\nkind = = 1\n", Path::new("w.toml")).unwrap_err();
    assert_eq!(e.line, Some(2));
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("Syntaxfehler")
    );
    let (w, warnings) = parse("widget = 5\n");
    assert!(w.is_empty());
    assert_eq!(warnings.len(), 1);
    // empty strings count as "not set"
    let (w, _) = parse("[[widget]]\nkind = \"terminal\"\nprofile = \"\"\nconnection = \"  \"\n");
    assert_eq!(w[0].profile, None);
    assert_eq!(w[0].connection, None);
}

#[test]
fn save_rejects_unusable_widgets() {
    let dir = TempDir::new("widgets-save-bad");
    let paths = Paths::in_home(&dir.0);
    let mut w = WidgetDef::new(WidgetKind::Terminal);
    w.icon = "  ".into();
    assert!(save_widgets(&paths, &[w]).is_err());
    let w = WidgetDef::new(WidgetKind::Command);
    assert!(save_widgets(&paths, &[w]).is_err());
    assert!(!paths.widgets_file().exists());
}

#[test]
fn config_loads_widgets_and_reports_their_warnings() {
    let dir = TempDir::new("widgets-config");
    let paths = Paths::in_home(&dir.0);
    let c = crate::config::Config::load_with_shells(&paths, vec![]).unwrap();
    assert_eq!(c.widgets, default_widgets());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.widgets_file(),
        "[[widget]]\nkind = \"settings\"\n[[widget]]\nkind = \"x\"\n",
    )
    .unwrap();
    let c = crate::config::Config::load_with_shells(&paths, vec![]).unwrap();
    assert_eq!(c.widgets.len(), 1);
    assert!(c.warnings.iter().any(|w| {
        w.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("unbekannte Art")
    }));
    std::fs::write(paths.widgets_file(), "[[widget\n").unwrap();
    assert!(crate::config::Config::load_with_shells(&paths, vec![]).is_err());
}

#[test]
fn directory_system_and_processes_widgets_load_and_save() {
    let dir = TempDir::new("widgets-m4");
    let paths = Paths::in_home(&dir.0);
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let mut fixed = WidgetDef::new(WidgetKind::Directory);
    fixed.label = "Projekte".into();
    fixed.cwd = Some("D:/Projekte".into());
    let list = vec![
        WidgetDef::new(WidgetKind::Directory),
        fixed,
        WidgetDef::new(WidgetKind::System),
        WidgetDef::new(WidgetKind::Processes),
    ];
    save_widgets(&paths, &list).unwrap();
    let text = std::fs::read_to_string(paths.widgets_file()).unwrap();
    assert!(text.contains("kind = \"directory\""), "{text}");
    assert!(text.contains("kind = \"processes\""), "{text}");
    let (back, warnings) = load_widgets(&paths, false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(back, list);
    assert_eq!(back[0].label, "");
    assert_eq!(
        back[0].display_label().resolve_in(tangram_i18n::Lang::De),
        "Verzeichnis"
    );
    assert_eq!(
        back[0].display_label().resolve_in(tangram_i18n::Lang::En),
        "Directory"
    );
    assert!(!text.contains("label = \"Verzeichnis\""), "{text}");
    assert_eq!(back[0].cwd, None, "no fixed folder: the active terminal's");
    assert_eq!(back[2].icon, "chart-line");
    for k in WidgetKind::ALL {
        assert_eq!(WidgetKind::parse(k.as_str()), Some(*k));
    }
}

#[test]
fn pick_connection_defaults_to_true_and_is_written_only_when_false() {
    let src = "[[widget]]
kind = \"terminal\"

[[widget]]
kind = \"terminal\"
pick_connection = false
";
    let (w, warnings) = parse_widgets(src, std::path::Path::new("widgets.toml")).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(w[0].pick_connection);
    assert!(!w[1].pick_connection);
    let text = widgets_to_toml(&w);
    assert_eq!(text.matches("pick_connection = false").count(), 2); // header comment + one entry
    assert!(!text.contains("pick_connection = true"));
    let (_, warnings) = parse_widgets(
        "[[widget]]
kind = \"terminal\"
pick_connection = \"x\"
",
        std::path::Path::new("widgets.toml"),
    )
    .unwrap();
    assert_eq!(warnings.len(), 1);
}

#[test]
fn rdp_widget_kind_roundtrips_and_is_default_only_with_rdp_targets() {
    assert_eq!(WidgetKind::parse("rdp"), Some(WidgetKind::Rdp));
    assert_eq!(
        WidgetKind::Rdp.title().resolve_in(tangram_i18n::Lang::De),
        "RDP"
    );
    assert!(WidgetKind::ALL.contains(&WidgetKind::Rdp));
    // Read.
    let (w, warnings) = parse(
        "[[widget]]
kind = \"rdp\"
",
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(w, vec![WidgetDef::new(WidgetKind::Rdp)]);
    assert_eq!(w[0].label, "");
    assert_eq!(w[0].icon, "desktop");
    // Write and read back.
    let dir = TempDir::new("widgets-rdp");
    let paths = Paths::in_home(&dir.0);
    save_widgets(&paths, &[WidgetDef::new(WidgetKind::Rdp)]).unwrap();
    let (back, warnings) = load_widgets(&paths, false).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(back, vec![WidgetDef::new(WidgetKind::Rdp)]);
    // Default list: without a file the widget follows "Verbindungen" only if an RDP target exists.
    let empty = TempDir::new("widgets-rdp-default");
    let paths = Paths::in_home(&empty.0);
    let kinds = |has| -> Vec<WidgetKind> {
        load_widgets(&paths, has)
            .unwrap()
            .0
            .iter()
            .map(|w| w.kind)
            .collect()
    };
    assert!(!kinds(false).contains(&WidgetKind::Rdp));
    let with = kinds(true);
    let at = with.iter().position(|k| *k == WidgetKind::Rdp);
    assert_eq!(
        at,
        with.iter()
            .position(|k| *k == WidgetKind::Connections)
            .map(|i| i + 1)
    );
    // A saved file is never changed by this.
    save_widgets(&paths, &[WidgetDef::new(WidgetKind::Terminal)]).unwrap();
    assert_eq!(kinds(true), [WidgetKind::Terminal]);
}

#[test]
fn multiexec_widget_kind_roundtrips_and_a_saved_file_stays() {
    assert_eq!(WidgetKind::parse("multiexec"), Some(WidgetKind::Multiexec));
    assert_eq!(WidgetKind::Multiexec.as_str(), "multiexec");
    for lang in [tangram_i18n::Lang::En, tangram_i18n::Lang::De] {
        assert_eq!(WidgetKind::Multiexec.title().resolve_in(lang), "Multiexec");
    }
    let (w, warnings) = parse(
        "[[widget]]
kind = \"multiexec\"
",
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(w, vec![WidgetDef::new(WidgetKind::Multiexec)]);
    assert_eq!(w[0].icon, "code-fork");
    let dir = TempDir::new("widgets-multiexec");
    let paths = Paths::in_home(&dir.0);
    save_widgets(&paths, &[WidgetDef::new(WidgetKind::Multiexec)]).unwrap();
    let (back, warnings) = load_widgets(&paths, false).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(back, vec![WidgetDef::new(WidgetKind::Multiexec)]);
    // Default list: before "Settings"; a saved file without it is never changed (like a saved list).
    let kinds: Vec<_> = default_widgets().iter().map(|w| w.kind).collect();
    let at = kinds.iter().position(|k| *k == WidgetKind::Multiexec);
    assert_eq!(
        at.map(|i| i + 1),
        kinds.iter().position(|k| *k == WidgetKind::Settings)
    );
    save_widgets(&paths, &[WidgetDef::new(WidgetKind::Terminal)]).unwrap();
    let (back, _) = load_widgets(&paths, true).unwrap();
    assert_eq!(back, vec![WidgetDef::new(WidgetKind::Terminal)]);
}

#[test]
fn saved_default_names_of_earlier_versions_become_no_label() {
    use tangram_i18n::Lang;
    let src = r#"
[[widget]]
kind = "directory"
label = "Verzeichnis"

[[widget]]
kind = "system"
label = "System"

[[widget]]
kind = "settings"
label = "Settings"

[[widget]]
kind = "processes"
label = "Verzeichnis"

[[widget]]
kind = "command"
command = "htop"
label = "Befehl"

[[widget]]
kind = "terminal"
label = "Mein Terminal"
"#;
    let (w, warnings) = parse(src);
    assert!(warnings.is_empty(), "{warnings:?}");
    let labels: Vec<_> = w.iter().map(|w| w.label.as_str()).collect();
    // only the default name of the widget's own kind is recognized
    assert_eq!(labels, ["", "", "", "Verzeichnis", "", "Mein Terminal"]);
    assert_eq!(w[0].display_label().resolve_in(Lang::En), "Directory");
    assert_eq!(w[2].display_label().resolve_in(Lang::De), "Einstellungen");
    assert_eq!(w[3].display_label().resolve_in(Lang::En), "Verzeichnis");
    assert_eq!(w[4].display_label().resolve_in(Lang::En), "Command");
    assert_eq!(w[5].display_label().resolve_in(Lang::En), "Mein Terminal");
    // the header comment is written in the language of the moment
    let en = tangram_i18n::with_language(Lang::En, || widgets_to_toml(&w));
    let de = tangram_i18n::with_language(Lang::De, || widgets_to_toml(&w));
    assert!(en.starts_with("# Sidebar widgets of Tangram Terminal"));
    assert!(de.starts_with("# Widgets der Seitenleiste von Tangram Terminal"));
    assert!(de.contains(r#"# cwd = "C:\\work""#), "{de}");
}

/// The kinds offered once to a file that lacks them.
const LATER: [WidgetKind; 2] = [WidgetKind::Multiexec, WidgetKind::Processes];

#[test]
fn a_later_widget_is_appended_once_and_stays_away_after_removal() {
    let dir = TempDir::new("widgets-later");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let src = "# my own widgets\r\n[[widget]]\r\nkind = \"terminal\"  # main shell\r\nicon = \"house\"\r\n";
    std::fs::write(&file, src).unwrap();

    assert_eq!(add_later_widgets(&paths).unwrap(), LATER);
    let text = std::fs::read_to_string(&file).unwrap();
    // The user's text, comments and line endings stay; the widget is added at the end.
    assert!(text.starts_with(src), "{text}");
    assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");
    let (list, warnings) = load_widgets(&paths, false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let kinds: Vec<_> = list.iter().map(|w| w.kind).collect();
    assert_eq!(
        kinds,
        [
            WidgetKind::Terminal,
            WidgetKind::Multiexec,
            WidgetKind::Processes
        ]
    );
    assert_eq!(list[1].icon, "code-fork");

    // Nothing new: the file is not touched again.
    assert!(add_later_widgets(&paths).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);

    // The user removes it: it does not come back.
    std::fs::write(&file, src).unwrap();
    assert!(add_later_widgets(&paths).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), src);
}

#[test]
fn a_later_widget_already_in_the_file_or_without_a_file_is_only_marked() {
    let dir = TempDir::new("widgets-later-mark");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    // No file: the defaults hold Multiexec; a file written later without it stays as it is.
    assert!(add_later_widgets(&paths).unwrap().is_empty());
    assert!(!file.exists());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let src = "[[widget]]\nkind = \"settings\"\nicon = \"gear\"\n";
    std::fs::write(&file, src).unwrap();
    assert!(add_later_widgets(&paths).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), src);

    // Already listed: the file is not written.
    let dir = TempDir::new("widgets-later-listed");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let src = "[[widget]]\nkind = \"multiexec\"\nicon = \"bolt\"\n[[widget]]\nkind = \"processes\"\nicon = \"list\"";
    std::fs::write(&file, src).unwrap();
    assert!(add_later_widgets(&paths).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), src);
}

#[test]
fn a_broken_widgets_file_is_left_alone_and_tried_again() {
    let dir = TempDir::new("widgets-later-broken");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let broken = "[[widget]\nkind = \"terminal\"\n";
    std::fs::write(&file, broken).unwrap();
    assert!(add_later_widgets(&paths).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
    // Fixed (without a final line break): now it is added.
    std::fs::write(
        &file,
        "[[widget]]\nkind = \"terminal\"\nicon = \"terminal\"",
    )
    .unwrap();
    assert_eq!(add_later_widgets(&paths).unwrap(), LATER);
    let (list, _) = load_widgets(&paths, false).unwrap();
    assert_eq!(list.len(), 3);
}

#[test]
fn a_byte_order_mark_stays_when_a_later_widget_is_appended() {
    let dir = TempDir::new("widgets-later-bom");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "\u{feff}[[widget]]\nkind = \"terminal\"\nicon = \"terminal\"\n",
    )
    .unwrap();
    assert_eq!(add_later_widgets(&paths).unwrap(), LATER);
    let raw = std::fs::read_to_string(&file).unwrap();
    assert!(raw.starts_with("\u{feff}[[widget]]"), "{raw:?}");
    assert_eq!(raw.matches('\u{feff}').count(), 1);
    assert_eq!(load_widgets(&paths, false).unwrap().0.len(), 3);
}

#[test]
fn processes_is_inserted_after_system_and_keeps_text_and_comments() {
    let dir = TempDir::new("widgets-later-after");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let src = "# mine\r\n[[widget]]\r\nkind = \"system\"\r\nicon = \"chart-line\"\r\n\r\n# the end\r\n[[widget]]\r\nkind = \"settings\"\r\nicon = \"gear\"\r\n";
    std::fs::write(&file, src).unwrap();
    assert_eq!(add_later_widgets(&paths).unwrap(), LATER);
    let text = std::fs::read_to_string(&file).unwrap();
    let (list, warnings) = load_widgets(&paths, false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let kinds: Vec<_> = list.iter().map(|w| w.kind).collect();
    assert_eq!(
        kinds,
        [
            WidgetKind::System,
            WidgetKind::Processes,
            WidgetKind::Settings,
            WidgetKind::Multiexec
        ]
    );
    // The comment above the next widget stays with it; line endings are kept.
    assert!(
        text.contains("\r\n\r\n# the end\r\n[[widget]]\r\nkind = \"settings\""),
        "{text:?}"
    );
    assert!(
        text.starts_with("# mine\r\n[[widget]]\r\nkind = \"system\""),
        "{text:?}"
    );
    assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");

    // System is the last widget: Processes follows it at the end.
    let dir = TempDir::new("widgets-later-after-last");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "[[widget]]\nkind = \"multiexec\"\nicon = \"bolt\"\n[[widget]]\nkind = \"system\"\nicon = \"chart\"\n",
    )
    .unwrap();
    assert_eq!(add_later_widgets(&paths).unwrap(), [WidgetKind::Processes]);
    let kinds: Vec<_> = load_widgets(&paths, false)
        .unwrap()
        .0
        .iter()
        .map(|w| w.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            WidgetKind::Multiexec,
            WidgetKind::System,
            WidgetKind::Processes
        ]
    );
}

#[test]
fn widget_target_defaults_to_local_and_roundtrips() {
    let (list, warnings) = parse(
        "[[widget]]\nkind = \"system\"\nconnection = \"old\"\n\
         [[widget]]\nkind = \"processes\"\ntarget = \"active\"\n\
         [[widget]]\nkind = \"directory\"\ntarget = \"connection\"\nconnection = \"build\"\n",
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(list[0].target, WidgetTarget::Local);
    assert_eq!(
        list[0].connection, None,
        "ignored without target = connection"
    );
    assert_eq!(list[1].target, WidgetTarget::Active);
    assert_eq!(list[2].target, WidgetTarget::Connection);
    assert_eq!(list[2].connection.as_deref(), Some("build"));
    let text = widgets_to_toml(&list);
    let body: String = text.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(body.matches("target =").count(), 2, "{text}");
    assert!(!body.contains("\"old\""), "{text}");
    assert_eq!(parse(&text).0, list);
    // Unknown target or no connection: the widget is skipped with a warning.
    let (list, warnings) = parse(
        "[[widget]]\nkind = \"system\"\ntarget = \"mars\"\n\
         [[widget]]\nkind = \"system\"\ntarget = \"connection\"\n",
    );
    assert!(list.is_empty());
    assert_eq!(warnings.len(), 2);
}

#[test]
fn old_default_icons_become_the_current_defaults() {
    let (list, _) = parse(
        "[[widget]]\nkind = \"directory\"\nicon = \"folder\"\n\
         [[widget]]\nkind = \"system\"\nicon = \"chart\"\n\
         [[widget]]\nkind = \"processes\"\nicon = \"list\"\n\
         [[widget]]\nkind = \"system\"\nicon = \"star\"\n",
    );
    let icons: Vec<_> = list.iter().map(|w| w.icon.as_str()).collect();
    assert_eq!(icons, ["folder-open", "chart-line", "list", "star"]);
}

#[test]
fn the_icon_appended_by_the_first_version_is_replaced_once_and_chosen_icons_stay() {
    for nl in ["\n", "\r\n"] {
        let dir = TempDir::new("widgets-icon-fix");
        let paths = Paths::in_home(&dir.0);
        let file = paths.widgets_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let head = format!("# mine{nl}[[widget]]{nl}kind = \"terminal\"{nl}icon = \"house\"{nl}");
        let block =
            |icon: &str| format!("{nl}[[widget]]{nl}kind = \"multiexec\"{nl}icon = \"{icon}\"{nl}");
        std::fs::write(&file, format!("{head}{}", block("tower-broadcast"))).unwrap();
        assert!(fix_multiexec_icon(&paths).unwrap());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{head}{}", block("code-fork"))
        );
        // Once only: a later choice of the old icon is the user's.
        std::fs::write(&file, format!("{head}{}", block("tower-broadcast"))).unwrap();
        assert!(!fix_multiexec_icon(&paths).unwrap());
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("tower-broadcast")
        );
    }
}

#[test]
fn a_multiexec_icon_that_is_not_the_appended_block_stays() {
    let dir = TempDir::new("widgets-icon-fix-own");
    let paths = Paths::in_home(&dir.0);
    let file = paths.widgets_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // Own icon; the old icon followed by more text (the user edited the file); the old icon as the first block.
    for src in [
        "[[widget]]\nkind = \"multiexec\"\nicon = \"bell\"\n",
        "\n[[widget]]\nkind = \"multiexec\"\nicon = \"tower-broadcast\"\nlabel = \"x\"\n",
        "[[widget]]\nkind = \"multiexec\"\nicon = \"tower-broadcast\"\n",
    ] {
        let _ = std::fs::remove_file(paths.state_file("widgets-icon-fix.txt"));
        std::fs::write(&file, src).unwrap();
        assert!(!fix_multiexec_icon(&paths).unwrap(), "{src:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), src);
    }
}
