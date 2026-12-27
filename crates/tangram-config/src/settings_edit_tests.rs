use super::*;
use crate::paths::testutil::TempDir;
use std::collections::BTreeMap;

fn setup(tag: &str, content: Option<&str>) -> (TempDir, Paths) {
    let dir = TempDir::new(tag);
    let paths = Paths::in_home(&dir.0);
    if let Some(c) = content {
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.settings_file(), c).unwrap();
    }
    (dir, paths)
}

fn read(paths: &Paths) -> String {
    std::fs::read_to_string(paths.settings_file()).unwrap()
}

fn load(paths: &Paths) -> Settings {
    Settings::parse(&read(paths), &paths.settings_file())
        .unwrap()
        .0
}

#[test]
fn set_replaces_the_commented_template_in_place() {
    let example = Settings::example_file();
    let (_d, paths) = setup("set-template", Some(&example));
    set_setting(&paths, "terminal", "font_size", 18.0).unwrap();
    let after = read(&paths);
    let before: Vec<&str> = example.lines().collect();
    let now: Vec<&str> = after.lines().collect();
    assert_eq!(before.len(), now.len());
    let changed: Vec<usize> = (0..before.len()).filter(|&i| before[i] != now[i]).collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!(before[changed[0]], "# font_size = 14.0");
    assert_eq!(now[changed[0]], "font_size = 18.0");
    assert_eq!(load(&paths).terminal.font_size, 18.0);
}

#[test]
fn reset_restores_the_example_file_byte_exactly() {
    let example = Settings::example_file();
    let (_d, paths) = setup("reset-template", Some(&example));
    let sets: Vec<(&str, &str, SettingValue)> = vec![
        ("terminal", "font_family", "Consolas".into()),
        ("terminal", "scrollback_lines", 500.into()),
        ("terminal", "cursor_shape", "beam".into()),
        ("terminal", "copy_on_select", true.into()),
        ("shell", "default", "cmd".into()),
        ("window", "zoom", 1.25.into()),
        ("sidebar", "side", "left".into()),
        ("sidebar", "labels", false.into()),
    ];
    for (t, k, v) in &sets {
        set_setting(&paths, t, k, v.clone()).unwrap();
    }
    assert_ne!(read(&paths), example);
    let s = load(&paths);
    assert!(!s.sidebar.labels);
    assert_eq!(s.sidebar.side, crate::SidebarSide::Left);
    for (t, k, _) in &sets {
        assert!(reset_setting(&paths, t, k).unwrap(), "{t}.{k}");
    }
    assert_eq!(read(&paths), example);
    // nothing active any more: no further change
    assert!(!reset_setting(&paths, "terminal", "font_size").unwrap());
}

/// A file created in one language is reset correctly while the program runs in the other one: the
/// comment above a template is recognized in both languages.
#[test]
fn reset_finds_the_template_in_a_file_of_the_other_language() {
    use tangram_i18n::{Lang, with_language};
    for (created, running) in [(Lang::De, Lang::En), (Lang::En, Lang::De)] {
        let example = with_language(created, Settings::example_file);
        let (_d, paths) = setup("reset-other-lang", Some(&example));
        with_language(running, || {
            set_setting(&paths, "window", "zoom", 1.5).unwrap();
            set_setting(&paths, "sidebar", "side", "left").unwrap();
            assert!(reset_setting(&paths, "window", "zoom").unwrap());
            assert!(reset_setting(&paths, "sidebar", "side").unwrap());
        });
        assert_eq!(read(&paths), example, "{created:?} -> {running:?}");
    }
}

/// The comment per action above the template of a keybinding is recognized in both languages as well.
#[test]
fn reset_keybinding_finds_the_template_in_a_file_of_the_other_language() {
    use tangram_i18n::{Lang, with_language};
    for (created, running) in [(Lang::De, Lang::En), (Lang::En, Lang::De)] {
        let example = with_language(created, Settings::example_file);
        let (_d, paths) = setup("reset-key-other-lang", Some(&example));
        with_language(running, || {
            for a in ["tab:new", "block:focus-3", "block:directory", "app:quit"] {
                set_keybinding(&paths, a, &["Alt+Shift+Q".to_string()]).unwrap();
                assert!(reset_keybinding(&paths, a).unwrap(), "{a}");
            }
        });
        assert_eq!(read(&paths), example, "{created:?} -> {running:?}");
    }
}

const HAND: &str = "# my settings\r\n\r\n[terminal]\r\nfont_size = 15  # big enough\r\n# keep me\r\ntheme = \"Nord\"\r\n\r\n[window]\r\nzoom = 1.5\r\n";

#[test]
fn set_keeps_comments_order_and_line_endings() {
    let (_d, paths) = setup("set-hand", Some(HAND));
    set_setting(&paths, "terminal", "font_size", 16).unwrap();
    assert_eq!(
        read(&paths),
        HAND.replace("font_size = 15  # big", "font_size = 16.0  # big")
    );
    // a new key in an existing section is appended to it
    set_setting(&paths, "terminal", "cursor_blink", false).unwrap();
    let t = read(&paths);
    assert!(
        t.starts_with("# my settings\r\n\r\n[terminal]\r\nfont_size = 16.0  # big enough\r\n# keep me\r\ntheme = \"Nord\"\r\ncursor_blink = false"),
        "{t}"
    );
    assert!(t.contains("[window]\r\nzoom = 1.5\r\n"));
    // a new section is appended at the end
    set_setting(&paths, "sidebar", "visible", false).unwrap();
    let s = load(&paths);
    assert!(!s.sidebar.visible);
    assert!(!s.terminal.cursor_blink);
    assert_eq!(s.terminal.theme, "Nord");
}

#[test]
fn reset_without_template_removes_the_line() {
    let (_d, paths) = setup("reset-hand", Some(HAND));
    assert!(reset_setting(&paths, "window", "zoom").unwrap());
    assert_eq!(
        read(&paths),
        "# my settings\r\n\r\n[terminal]\r\nfont_size = 15  # big enough\r\n# keep me\r\ntheme = \"Nord\"\r\n\r\n[window]\r\n"
    );
    assert_eq!(load(&paths).window.zoom, 1.0);
    assert!(!reset_setting(&paths, "window", "zoom").unwrap());
}

#[test]
fn invalid_values_are_rejected_and_nothing_is_written() {
    let example = Settings::example_file();
    let (_d, paths) = setup("invalid", Some(&example));
    let cases: Vec<(&str, &str, SettingValue, &str)> = vec![
        ("terminal", "font_size", 500.into(), "6"),
        ("terminal", "font_size", "groß".into(), "Zahl"),
        ("terminal", "cursor_shape", "dreieck".into(), "block"),
        ("terminal", "copy_on_select", 1.into(), "true oder false"),
        ("terminal", "scrollback_lines", 1.5.into(), "ganze Zahl"),
        ("terminal", "scrollback_lines", (-1).into(), "ganze Zahl"),
        ("sidebar", "side", "oben".into(), "right"),
        ("terminal", "bogus", 1.into(), "Unbekannte Einstellung"),
    ];
    for (t, k, v, needle) in cases {
        let e = set_setting(&paths, t, k, v).unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains(needle),
            "{t}.{k}: {}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
    }
    assert_eq!(read(&paths), example);
    // an integer is fine for a number with fraction
    set_setting(&paths, "window", "zoom", 2).unwrap();
    assert!(read(&paths).contains("zoom = 2.0"));
}

#[test]
fn window_background_round_trip() {
    let example = Settings::example_file();
    let (_d, paths) = setup("background", Some(&example));
    set_setting(&paths, "window", "background_opacity", 40).unwrap();
    set_setting(&paths, "window", "background_blur", true).unwrap();
    let s = load(&paths);
    assert_eq!(s.window.background_opacity, 40);
    assert!(s.window.background_blur);
    assert!(read(&paths).contains("background_opacity = 40"));
    // Out of range: refused, the file keeps the last good value.
    let e = set_setting(&paths, "window", "background_opacity", 101).unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("0 bis 100"),
        "{}",
        e.message.resolve_in(tangram_i18n::Lang::De)
    );
    assert_eq!(load(&paths).window.background_opacity, 40);
    // Back to the defaults: the example file again, byte for byte.
    reset_setting(&paths, "window", "background_opacity").unwrap();
    reset_setting(&paths, "window", "background_blur").unwrap();
    assert_eq!(read(&paths), example);
    assert_eq!(load(&paths).window, Settings::default().window);
}

#[test]
fn broken_file_is_never_overwritten() {
    let (_d, paths) = setup("broken", Some("[terminal]\nfont_size = = 3\n"));
    assert!(set_setting(&paths, "terminal", "theme", "Nord").is_err());
    assert_eq!(read(&paths), "[terminal]\nfont_size = = 3\n");
    let (_d, paths) = setup("broken2", Some("[terminal]\nfont_size = 500\n"));
    assert!(set_setting(&paths, "terminal", "theme", "Nord").is_err());
    assert_eq!(read(&paths), "[terminal]\nfont_size = 500\n");
}

#[test]
fn missing_file_is_created_from_the_example() {
    let (_d, paths) = setup("missing", None);
    assert!(!reset_setting(&paths, "terminal", "theme").unwrap());
    assert!(!paths.settings_file().exists());
    tangram_i18n::with_language(tangram_i18n::Lang::De, || {
        set_setting(&paths, "terminal", "theme", "Nord")
    })
    .unwrap();
    let t = read(&paths);
    assert!(t.contains("\ntheme = \"Nord\"\n"));
    assert!(t.contains("# Erlaubt:"));
    assert_eq!(load(&paths).terminal.theme, "Nord");
    assert!(!paths.config_dir.join("settings.toml.tmp").exists());
}

#[test]
fn bom_is_kept() {
    let (_d, paths) = setup("bom", Some("\u{feff}[terminal]\nfont_size = 15\n"));
    set_setting(&paths, "terminal", "font_size", 16).unwrap();
    assert_eq!(read(&paths), "\u{feff}[terminal]\nfont_size = 16.0\n");
}

#[test]
fn f32_values_are_written_short() {
    let (_d, paths) = setup("f32", Some(""));
    set_setting(&paths, "terminal", "line_height", 1.1f32).unwrap();
    assert!(read(&paths).contains("line_height = 1.1\n"));
}

#[test]
fn keybindings_set_empty_and_reset() {
    let example = Settings::example_file();
    let (_d, paths) = setup("keys", Some(&example));
    set_keybinding(&paths, "tab:new", &["Ctrl+T".to_string()]).unwrap();
    assert!(read(&paths).contains("\n\"tab:new\" = [\"Ctrl+T\"]\n"));
    assert_eq!(load(&paths).keybindings["tab:new"], vec!["Ctrl+T"]);

    // "no shortcut" is explicit and differs from the default
    set_keybinding(&paths, "tab:close", &[]).unwrap();
    assert!(read(&paths).contains("\n\"tab:close\" = []\n"));
    let (map, _) = crate::keymap::Keymap::with_overrides(&load(&paths).keybindings).unwrap();
    assert!(map.bindings_for("tab:close").is_empty());
    assert!(
        !crate::keymap::Keymap::defaults()
            .bindings_for("tab:close")
            .is_empty()
    );

    // two keys
    set_keybinding(&paths, "tab:next", &["Ctrl+Tab".into(), "Alt+]".into()]).unwrap();
    assert_eq!(load(&paths).keybindings["tab:next"].len(), 2);

    for a in ["tab:new", "tab:close", "tab:next"] {
        assert!(reset_keybinding(&paths, a).unwrap());
    }
    assert_eq!(read(&paths), example);
    assert!(!reset_keybinding(&paths, "tab:new").unwrap());
}

/// The block actions have no factory shortcut and can be bound and reset.
#[test]
fn unbound_open_actions_can_be_bound() {
    let example = Settings::example_file();
    let (_d, paths) = setup("keys-open", Some(&example));
    let defaults = crate::keymap::Keymap::defaults();
    for a in ["block:directory", "block:system", "block:processes"] {
        assert!(defaults.bindings_for(a).is_empty(), "{a}");
        let def = crate::keymap::action_defs()
            .into_iter()
            .find(|d| d.id == a)
            .unwrap();
        assert!(def.defaults.is_empty());
        assert_eq!(
            def.category().title().resolve_in(tangram_i18n::Lang::De),
            "Blöcke"
        );
        let label = def.label().resolve_in(tangram_i18n::Lang::De);
        assert!(label.ends_with("öffnen"), "{label}");
        let label = def.label().resolve_in(tangram_i18n::Lang::En);
        assert!(label.starts_with("Open "), "{label}");
    }
    set_keybinding(&paths, "block:directory", &["Alt+Shift+E".to_string()]).unwrap();
    assert!(read(&paths).contains("\n\"block:directory\" = [\"Alt+Shift+E\"]\n"));
    let (map, _) = crate::keymap::Keymap::with_overrides(&load(&paths).keybindings).unwrap();
    assert_eq!(map.bindings_for("block:directory").len(), 1);
    assert!(map.conflicts().is_empty());
    assert!(reset_keybinding(&paths, "block:directory").unwrap());
    assert_eq!(read(&paths), example);
}

#[test]
fn keybinding_errors() {
    let example = Settings::example_file();
    let (_d, paths) = setup("keys-bad", Some(&example));
    let e = set_keybinding(&paths, "tab:nope", &[]).unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("Unbekannte Aktion")
    );
    let e = set_keybinding(&paths, "tab:new", &["Strg+Hä".to_string()]).unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("Tastenkürzel"),
        "{}",
        e.message.resolve_in(tangram_i18n::Lang::De)
    );
    assert_eq!(read(&paths), example);
    assert!(reset_keybinding(&paths, "tab:nope").is_err());
}

#[test]
fn keybinding_without_keybindings_section_creates_it() {
    let (_d, paths) = setup("keys-new", Some("[terminal]\nfont_size = 15\n"));
    set_keybinding(&paths, "term:find", &["Ctrl+F".to_string()]).unwrap();
    assert_eq!(load(&paths).keybindings["term:find"], vec!["Ctrl+F"]);
    assert!(read(&paths).contains("[keybindings]\n\"term:find\" = [\"Ctrl+F\"]"));
    assert!(reset_keybinding(&paths, "term:find").unwrap());
    assert!(load(&paths).keybindings.is_empty());
}

fn profile(id: &str, program: &str) -> ShellProfileDef {
    ShellProfileDef {
        id: id.into(),
        name: None,
        program: program.into(),
        args: vec![],
        cwd: None,
        env: BTreeMap::new(),
        admin: false,
    }
}

#[test]
fn a_profile_as_administrator_is_written_and_read_and_cleared() {
    let (_d, paths) = setup("profile-admin", Some("[shell]\n"));
    let mut p = profile("pwsh-admin", "pwsh.exe");
    p.admin = true;
    upsert_shell_profile(&paths, &p).unwrap();
    assert!(read(&paths).contains("admin = true"), "{}", read(&paths));
    assert_eq!(load(&paths).shell.profiles, vec![p.clone()]);
    // Off again: the key goes (nothing is written for a normal profile).
    p.admin = false;
    upsert_shell_profile(&paths, &p).unwrap();
    assert!(!read(&paths).contains("admin ="), "{}", read(&paths));
    assert_eq!(load(&paths).shell.profiles, vec![p]);
}

#[test]
fn shell_profiles_upsert_remove_and_default() {
    let example = Settings::example_file();
    let (_d, paths) = setup("profiles", Some(&example));
    let mut wsl = profile("wsl", "wsl.exe");
    wsl.name = Some("Ubuntu (WSL)".into());
    wsl.args = vec!["-d".into(), "Ubuntu".into()];
    wsl.cwd = Some("C:\\Users\\ich".into());
    wsl.env.insert("MEINE_VARIABLE".into(), "wert \"1\"".into());
    upsert_shell_profile(&paths, &wsl).unwrap();
    upsert_shell_profile(&paths, &profile("zsh", "zsh")).unwrap();
    let s = load(&paths);
    assert_eq!(s.shell.profiles, vec![wsl.clone(), profile("zsh", "zsh")]);
    // the example's comments are all still there
    assert!(read(&paths).starts_with(&example));

    set_default_shell(&paths, "wsl").unwrap();
    assert_eq!(load(&paths).shell.default, "wsl");

    // update in place keeps the position and other profiles
    let mut wsl2 = wsl.clone();
    wsl2.args = vec!["-d".into(), "Debian".into()];
    wsl2.cwd = None;
    upsert_shell_profile(&paths, &wsl2).unwrap();
    let s = load(&paths);
    assert_eq!(s.shell.profiles, vec![wsl2, profile("zsh", "zsh")]);

    assert!(remove_shell_profile(&paths, "wsl").unwrap());
    assert!(!remove_shell_profile(&paths, "wsl").unwrap());
    assert!(remove_shell_profile(&paths, "zsh").unwrap());
    assert!(load(&paths).shell.profiles.is_empty());
    assert!(!read(&paths).contains("\n[[shell.profiles]]\n"));
}

#[test]
fn profile_updates_keep_comments_and_work_without_shell_section() {
    let src = "# top\n[terminal]\nfont_size = 15\n\n[[shell.profiles]]\n# my pwsh\nid = \"p\"\nprogram = \"pwsh\" # inline\n";
    let (_d, paths) = setup("profiles2", Some(src));
    let mut p = profile("p", "pwsh.exe");
    p.args = vec!["-NoLogo".into()];
    upsert_shell_profile(&paths, &p).unwrap();
    let t = read(&paths);
    assert!(
        t.contains("# my pwsh\nid = \"p\"\nprogram = \"pwsh.exe\" # inline\n"),
        "{t}"
    );
    assert_eq!(load(&paths).shell.profiles, vec![p]);

    let (_d, paths) = setup("profiles3", Some("[terminal]\nfont_size = 15\n"));
    upsert_shell_profile(&paths, &profile("a", "a.exe")).unwrap();
    assert_eq!(load(&paths).shell.profiles.len(), 1);
    assert!(!read(&paths).contains("[shell]"), "{}", read(&paths));
    assert!(upsert_shell_profile(&paths, &profile("", "x")).is_err());
    assert!(upsert_shell_profile(&paths, &profile("x", " ")).is_err());
    assert!(set_default_shell(&paths, "").is_err());
}

#[test]
fn every_schema_setting_has_a_current_value_of_its_type() {
    let s = Settings::default();
    for d in crate::schema::settings_schema() {
        let v = s.value(d.key).unwrap_or_else(|| panic!("{}", d.key));
        assert!(
            v.same_as(&SettingValue::from(d.default)),
            "{}: {v:?}",
            d.key
        );
        assert!(
            validate_setting(d.section(), d.name(), &v).is_ok(),
            "{}",
            d.key
        );
    }
    assert_eq!(s.value("terminal.nope"), None);
}

#[test]
fn current_value_follows_the_file() {
    let (_d, paths) = setup("value", None);
    set_setting(&paths, "terminal", "line_height", 1.1f32).unwrap();
    set_setting(&paths, "terminal", "cursor_shape", "beam").unwrap();
    let s = load(&paths);
    assert_eq!(
        s.value("terminal.line_height"),
        Some(SettingValue::Float(1.1))
    );
    assert_eq!(
        s.value("terminal.cursor_shape").map(|v| v.display()),
        Some("beam".to_string())
    );
    assert_eq!(SettingValue::Float(14.0).display(), "14.0");
    assert!(SettingValue::Int(2).same_as(&SettingValue::Float(2.0)));
    assert!(!SettingValue::Float(1.1).same_as(&SettingValue::Float(1.2)));
}

#[test]
fn close_terminal_guard_is_saved_and_reset() {
    // An old file without the key gets the default.
    let (_d, paths) = setup("close-guard", Some("[window]\nzoom = 1.0\n"));
    let guard = |p: &Paths| load(p).window.confirm_close_terminal;
    assert_eq!(guard(&paths), crate::CloseTerminalGuard::Running);
    set_setting(&paths, "window", "confirm_close_terminal", "always").unwrap();
    assert_eq!(guard(&paths), crate::CloseTerminalGuard::Always);
    assert!(read(&paths).contains("confirm_close_terminal = \"always\""));
    set_setting(&paths, "window", "confirm_close_terminal", "never").unwrap();
    assert_eq!(guard(&paths), crate::CloseTerminalGuard::Never);
    assert!(set_setting(&paths, "window", "confirm_close_terminal", "oft").is_err());
    assert_eq!(guard(&paths), crate::CloseTerminalGuard::Never);
    reset_setting(&paths, "window", "confirm_close_terminal").unwrap();
    assert_eq!(guard(&paths), crate::CloseTerminalGuard::Running);
}

#[test]
fn second_start_is_saved_and_refused_when_unknown() {
    // An old file without the key.
    let (_d, paths) = setup("second-start", Some("[window]\nzoom = 1.0\n"));
    assert_eq!(load(&paths).window.second_start, crate::SecondStart::Focus);
    set_setting(&paths, "window", "second_start", "new-window").unwrap();
    assert_eq!(
        load(&paths).window.second_start,
        crate::SecondStart::NewWindow
    );
    assert!(read(&paths).contains("second_start = \"new-window\""));
    assert!(set_setting(&paths, "window", "second_start", "zweite").is_err());
    assert_eq!(
        load(&paths).window.second_start,
        crate::SecondStart::NewWindow
    );
    reset_setting(&paths, "window", "second_start").unwrap();
    assert_eq!(load(&paths).window.second_start, crate::SecondStart::Focus);
}

#[test]
fn new_blocks_in_tabs_defaults_on_and_is_saved() {
    let (_d, paths) = setup("blocks-in-tabs", Some("[window]\nzoom = 1.0\n"));
    assert!(load(&paths).window.new_blocks_in_tabs);
    set_setting(&paths, "window", "new_blocks_in_tabs", false).unwrap();
    assert!(!load(&paths).window.new_blocks_in_tabs);
    assert!(read(&paths).contains("new_blocks_in_tabs = false"));
    reset_setting(&paths, "window", "new_blocks_in_tabs").unwrap();
    assert!(load(&paths).window.new_blocks_in_tabs);
}

#[test]
fn an_explicit_new_blocks_in_tabs_off_is_kept() {
    let toml = "[window]\nnew_blocks_in_tabs = false\n";
    let (_d, paths) = setup("blocks-beside", Some(toml));
    assert!(!load(&paths).window.new_blocks_in_tabs);
    assert_eq!(read(&paths), toml);
}

#[test]
fn files_in_new_block_defaults_on_and_is_saved() {
    let (_d, paths) = setup("files-in-block", Some("[window]\nzoom = 1.0\n"));
    assert!(load(&paths).window.files_in_new_block);
    set_setting(&paths, "window", "files_in_new_block", false).unwrap();
    assert!(!load(&paths).window.files_in_new_block);
    assert!(read(&paths).contains("files_in_new_block = false"));
    reset_setting(&paths, "window", "files_in_new_block").unwrap();
    assert!(load(&paths).window.files_in_new_block);
}

#[test]
fn wrap_by_default_defaults_on_and_is_saved() {
    let (_d, paths) = setup("wrap-default", Some("[window]\nzoom = 1.0\n"));
    assert!(load(&paths).window.wrap_by_default);
    set_setting(&paths, "window", "wrap_by_default", false).unwrap();
    assert!(!load(&paths).window.wrap_by_default);
    assert!(read(&paths).contains("wrap_by_default = false"));
    reset_setting(&paths, "window", "wrap_by_default").unwrap();
    assert!(load(&paths).window.wrap_by_default);
}

#[test]
fn connections_list_is_grouped_by_default_and_the_choice_is_saved() {
    let (_d, paths) = setup("conn-flat", Some("[window]\nzoom = 1.0\n"));
    assert!(!load(&paths).window.connections_flat);
    set_setting(&paths, "window", "connections_flat", true).unwrap();
    assert!(load(&paths).window.connections_flat);
    assert!(read(&paths).contains("connections_flat = true"));
    reset_setting(&paths, "window", "connections_flat").unwrap();
    assert!(!load(&paths).window.connections_flat);
}

#[test]
fn rdp_routes_are_written_and_removed_keeping_comments() {
    let example = Settings::example_file();
    let (_d, paths) = setup("rdp-route", Some(&example));
    assert!(load(&paths).rdp_shortcuts.is_empty());
    set_rdp_route(&paths, "tab:new", RdpRoute::Local).unwrap();
    set_rdp_route(&paths, "block:close", RdpRoute::Session).unwrap();
    let s = load(&paths);
    assert_eq!(s.rdp_shortcuts.get("tab:new"), Some(&RdpRoute::Local));
    assert_eq!(s.rdp_shortcuts.get("block:close"), Some(&RdpRoute::Session));
    let text = read(&paths);
    assert!(text.contains("\n\"tab:new\" = \"local\""), "{text}");
    // The example comment of the section stays.
    assert!(text.contains("#   \"tab:new\" = \"local\""), "{text}");
    // Changing a route edits the line in place.
    set_rdp_route(&paths, "tab:new", RdpRoute::Session).unwrap();
    assert_eq!(
        load(&paths).rdp_shortcuts.get("tab:new"),
        Some(&RdpRoute::Session)
    );
    assert!(reset_rdp_route(&paths, "tab:new").unwrap());
    assert!(!reset_rdp_route(&paths, "tab:new").unwrap());
    let s = load(&paths);
    assert_eq!(s.rdp_shortcuts.get("tab:new"), None);
    assert_eq!(s.rdp_shortcuts.len(), 1);
    // Back to the example file once both are removed.
    assert!(reset_rdp_route(&paths, "block:close").unwrap());
    assert_eq!(read(&paths), example);
    assert!(set_rdp_route(&paths, "foo:bar", RdpRoute::Local).is_err());
}

#[test]
fn rdp_routes_check_values_and_warn_about_unknown_actions() {
    let p = std::path::Path::new("settings.toml");
    let e = Settings::parse("[rdp_shortcuts]\n\"tab:new\" = \"lokal\"\n", p).unwrap_err();
    assert_eq!(e.line, Some(2));
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("\"session\""),
        "{}",
        e.message.resolve_in(tangram_i18n::Lang::De)
    );
    let e = Settings::parse("[rdp_shortcuts]\n\"tab:new\" = true\n", p).unwrap_err();
    assert_eq!(e.line, Some(2));
    let (s, w) = Settings::parse(
        "[rdp_shortcuts]\n\"tab:new\" = \"local\"\n\"foo:bar\" = \"session\"\n",
        p,
    )
    .unwrap();
    assert_eq!(s.rdp_shortcuts.get("tab:new"), Some(&RdpRoute::Local));
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].line, Some(3));
    assert!(
        w[0].message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("foo:bar"),
        "{}",
        w[0].message.resolve_in(tangram_i18n::Lang::De)
    );
}

#[test]
fn first_rdp_route_goes_below_the_intro_comment_even_before_another_table() {
    // Another table follows the (still empty) section: its header takes the comment as prefix in toml_edit.
    let example = format!(
        "{}\n[[shell.profiles]]\nid = \"wsl\"\nprogram = \"wsl.exe\"\n",
        Settings::example_file()
    );
    let (_d, paths) = setup("rdp-route-before-table", Some(&example));
    set_rdp_route(&paths, "tab:new", RdpRoute::Local).unwrap();
    let text = read(&paths);
    let header = text.find("[rdp_shortcuts]").unwrap();
    let comment = text.find("#   \"tab:new\" = \"local\"").unwrap();
    let entry = text.rfind("= \"local\"").unwrap();
    let next = text.rfind("[[shell.profiles]]").unwrap();
    assert!(
        header < comment && comment < entry && entry < next,
        "{text}"
    );
    assert_eq!(
        load(&paths).rdp_shortcuts.get("tab:new"),
        Some(&RdpRoute::Local)
    );
}

/// Saving goes through a temporary file with an unpredictable name: a file planted at the old fixed name
/// (`settings.toml.tmp`) is neither used nor removed, and nothing else is left behind.
#[test]
fn saving_ignores_a_planted_temporary_file_and_leaves_none() {
    let (_d, paths) = setup("save-tmp", Some("[terminal]\nfont_size = 12\n"));
    let planted = paths.config_dir.join("settings.toml.tmp");
    std::fs::write(&planted, "planted").unwrap();
    set_setting(&paths, "terminal", "font_size", 18.0).unwrap();
    assert_eq!(load(&paths).terminal.font_size, 18.0);
    assert_eq!(std::fs::read_to_string(&planted).unwrap(), "planted");
    assert_eq!(
        tangram_testutil::entries(&paths.config_dir),
        ["settings.toml", "settings.toml.tmp"]
    );
}

/// Linux: the settings file is only for the user (0600), also when it was wider before, and the folder created
/// for it is 0700.
#[cfg(unix)]
#[test]
fn settings_are_only_for_the_user() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let (_d, paths) = setup("save-private", None);
    set_setting(&paths, "terminal", "font_size", 18.0).unwrap();
    assert_eq!(mode(&paths.settings_file()), 0o600);
    assert_eq!(mode(&paths.config_dir), 0o700);
    std::fs::set_permissions(
        paths.settings_file(),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    set_setting(&paths, "terminal", "font_size", 19.0).unwrap();
    assert_eq!(mode(&paths.settings_file()), 0o600);
}

/// Windows: an access list of the settings file's own (here an extra entry for LOCAL SERVICE) survives saving.
#[cfg(windows)]
#[test]
fn the_access_rights_of_the_settings_file_survive_saving() {
    let (_d, paths) = setup("save-acl", Some("[terminal]\nfont_size = 12\n"));
    tangram_testutil::acl::give_own_acl(&paths.settings_file());
    set_setting(&paths, "terminal", "font_size", 18.0).unwrap();
    assert_eq!(load(&paths).terminal.font_size, 18.0);
    assert!(
        tangram_testutil::acl::has_own_acl(&paths.settings_file()),
        "{}",
        tangram_testutil::acl::sddl(&paths.settings_file())
    );
}
