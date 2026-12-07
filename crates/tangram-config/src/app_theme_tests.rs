use super::*;
use crate::paths::testutil::TempDir;

fn paths(tag: &str) -> (TempDir, Paths) {
    let dir = TempDir::new(tag);
    let p = Paths::in_home(&dir.0);
    (dir, p)
}

fn load(paths: &Paths) -> AppThemeSet {
    AppThemeSet::load_dir(&paths.app_themes_dir(), &mut Vec::new()).unwrap()
}

fn parse(src: &str) -> Result<(AppTheme, Vec<ConfigIssue>), ConfigIssue> {
    let mut w = Vec::new();
    AppTheme::parse("Mein", src, Path::new("app-themes/Mein.toml"), &mut w).map(|t| (t, w))
}

#[test]
fn hex_with_and_without_alpha() {
    assert_eq!(Rgba::from_hex("#102030"), Some(Rgba::rgb(0x102030)));
    assert_eq!(Rgba::from_hex("#fff"), Some(Rgba::rgb(0xFFFFFF)));
    assert_eq!(Rgba::from_hex("#0000008c"), Some(Rgba::black_alpha(140)));
    assert_eq!(Rgba::from_hex("0000008c"), None);
    assert_eq!(Rgba::from_hex("#00000g8c"), None);
    assert_eq!(Rgba::rgb(0x102030).to_hex(), "#102030");
    assert_eq!(Rgba::black_alpha(140).to_hex(), "#0000008c");
}

#[test]
fn keys_are_unique_and_round_trip() {
    for (i, a) in AppColor::ALL.iter().enumerate() {
        assert_eq!(AppColor::from_key(a.key()), Some(*a));
        for lang in [tangram_i18n::Lang::De, tangram_i18n::Lang::En] {
            assert!(!a.label().resolve_in(lang).is_empty());
        }
        for b in &AppColor::ALL[i + 1..] {
            assert_ne!(a.key(), b.key());
        }
    }
    // every group has colours, every colour is in a listed group
    for g in AppColorGroup::ALL {
        assert!(g.colors().next().is_some(), "{g:?}");
    }
    assert_eq!(
        AppColorGroup::ALL
            .iter()
            .map(|g| g.colors().count())
            .sum::<usize>(),
        AppColor::COUNT
    );
}

#[test]
fn builtins_set_every_normal_colour_and_no_derived_one() {
    for t in builtin_app_themes() {
        for c in AppColor::ALL {
            assert_eq!(t.get(c).is_none(), c.is_derived(), "{} {c:?}", t.name);
        }
    }
}

#[test]
fn dark_design_keeps_the_old_look() {
    let p = default_app_theme().resolve(None);
    assert!(p.is_dark());
    assert_eq!(p.get(AppColor::WindowBg), Rgba::rgb(0x202020));
    assert_eq!(p.get(AppColor::Accent), Rgba::rgb(0xF58A2A));
    // old `accent_bg()`: accent over the tab colour, 28 %
    assert_eq!(p.get(AppColor::SelectionBg), Rgba::rgb(0x604227));
    // old `accent_dim()`: accent mixed with black, 45 %
    assert_eq!(p.get(AppColor::BlockHeaderLine), Rgba::rgb(0x874C17));
    assert_eq!(
        p.get(AppColor::DropZone),
        Rgba::rgb(0xF58A2A).with_alpha(0x50)
    );
    assert_eq!(p.get(AppColor::MenuBorder), p.get(AppColor::Accent));
    let light = builtin_app_themes()
        .into_iter()
        .find(|t| t.name == LIGHT_APP_THEME)
        .unwrap()
        .resolve(None);
    assert!(!light.is_dark());
}

#[test]
fn text_is_readable_on_its_surfaces() {
    // WCAG contrast of text against the main surfaces, both built-in designs.
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (la, lb) = (a.luminance(), b.luminance());
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }
    for t in builtin_app_themes() {
        let p = t.resolve(None);
        for bg in [
            AppColor::PanelBg,
            AppColor::MenuBg,
            AppColor::SidebarBg,
            AppColor::BlockHeaderBg,
            AppColor::SettingsRow,
            AppColor::TabBg,
        ] {
            let c = contrast(p.get(AppColor::Text), p.get(bg));
            assert!(c >= 7.0, "{} text on {bg:?}: {c}", t.name);
            let c = contrast(p.get(AppColor::TextSecondary), p.get(bg));
            assert!(c >= 4.5, "{} secondary text on {bg:?}: {c}", t.name);
        }
    }
}

#[test]
fn multiexec_colours_are_readable_and_apart_from_the_accent() {
    // The chip text on the chip, the colour against the block header and the tab, and
    // never the accent (focus frame) itself.
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (la, lb) = (a.luminance(), b.luminance());
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }
    for t in builtin_app_themes() {
        let p = t.resolve(None);
        let m = p.get(AppColor::Multiexec);
        let c = contrast(p.get(AppColor::MultiexecText), m);
        assert!(c >= 4.5, "{} chip text: {c}", t.name);
        for bg in [AppColor::BlockHeaderBg, AppColor::TabBg, AppColor::WindowBg] {
            let c = contrast(m, p.get(bg));
            assert!(c >= 3.0, "{} multiexec on {bg:?}: {c}", t.name);
        }
        assert_ne!(m, p.get(AppColor::Accent));
        assert_ne!(m, p.get(AppColor::BlockFocusBorder));
    }
    // A design file of an earlier version has no such keys: the base design's values.
    let (t, _) = parse("base = \"Tide Light\"\ntext = \"#000000\"\n").unwrap();
    let light = builtin_app_theme(LIGHT_APP_THEME).unwrap().resolve(None);
    let p = t.resolve(None);
    assert_eq!(p.get(AppColor::Multiexec), light.get(AppColor::Multiexec));
    assert_eq!(
        p.get(AppColor::MultiexecText),
        light.get(AppColor::MultiexecText)
    );
}

#[test]
fn accent_override_replaces_the_accent_and_its_tints() {
    let t = default_app_theme();
    let green = Rgb::from_u32(0x3FB950);
    let p = t.resolve(Some(green));
    assert_eq!(p.get(AppColor::Accent), Rgba::from(green));
    assert_eq!(p.get(AppColor::BlockFocusBorder), Rgba::from(green));
    assert_ne!(
        p.get(AppColor::SelectionBg),
        t.resolve(None).get(AppColor::SelectionBg)
    );
    // the old default and an empty setting mean: the design's accent
    assert_eq!(accent_override(""), None);
    assert_eq!(accent_override("#f58a2a"), None);
    assert_eq!(accent_override(" #3fb950 "), Some(green));
    assert_eq!(accent_override("nope"), None);
}

#[test]
fn missing_colours_come_from_the_base_design() {
    let (t, w) = parse("base = \"Tide Hell\"\nwindow_bg = \"#112233\"\n").unwrap();
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(t.base, LIGHT_APP_THEME);
    let p = t.resolve(None);
    let light = builtin_app_theme(LIGHT_APP_THEME).unwrap().resolve(None);
    assert_eq!(p.get(AppColor::WindowBg), Rgba::rgb(0x112233));
    assert_eq!(p.get(AppColor::Text), light.get(AppColor::Text));
    assert_eq!(p.get(AppColor::ChipOk), light.get(AppColor::ChipOk));
    // no base: "Tangram Dark"
    let (t, _) = parse("text = \"#ffffff\"\n").unwrap();
    assert_eq!(t.base, DEFAULT_APP_THEME);
    assert_eq!(t.base_value(AppColor::Text), Some(Rgba::rgb(0xE0E0E0)));
}

#[test]
fn own_accent_moves_the_derived_colours_unless_they_are_set() {
    let (t, _) = parse("accent = \"#3fb950\"\nmenu_border = \"#ff0000\"\n").unwrap();
    let p = t.resolve(None);
    assert_eq!(p.get(AppColor::BlockFocusBorder), Rgba::rgb(0x3FB950));
    assert_eq!(p.get(AppColor::MenuBorder), Rgba::rgb(0xFF0000));
}

#[test]
fn bad_files_are_reported() {
    let e = parse("window_bg = \"blau\"\n").unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("window_bg"),
        "{}",
        e.message.resolve_in(tangram_i18n::Lang::De)
    );
    assert_eq!(e.line, Some(1));
    let e = parse("window_bg = 5\n").unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("keine gültige Farbe"),
        "{}",
        e.message.resolve_in(tangram_i18n::Lang::De)
    );
    let e = parse("window_bg = \n").unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .starts_with("Ungültiges App-Design"),
        "{}",
        e.message.resolve_in(tangram_i18n::Lang::De)
    );
    // unknown keys and an unknown base are warnings only
    let (t, w) = parse("base = \"Gibts nicht\"\nfoo = \"#000000\"\n").unwrap();
    assert_eq!(t.base, DEFAULT_APP_THEME);
    assert_eq!(w.len(), 2, "{w:?}");
}

#[test]
fn toml_round_trip() {
    let mut t = builtin_app_theme(LIGHT_APP_THEME).unwrap().copy_as("Kopie");
    t.set(AppColor::Shadow, Some(Rgba::black_alpha(12)));
    t.set(AppColor::Text, None);
    let src = t.to_toml();
    assert!(src.contains("base = \"Tangram Light\""), "{src}");
    assert!(
        !src.contains("selection_bg"),
        "derived colours are not written: {src}"
    );
    let mut w = Vec::new();
    let back = AppTheme::parse("Kopie", &src, Path::new("Kopie.toml"), &mut w).unwrap();
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(back, t);
}

#[test]
fn save_load_rename_delete() {
    let (_d, p) = paths("app-theme-edit");
    let t = default_app_theme().copy_as("Mein Design");
    save_app_theme(&p, &t).unwrap();
    let set = load(&p);
    assert_eq!(set.get("mein design"), Some(&t));
    assert_eq!(set.names().len(), 3);

    rename_app_theme(&p, "Mein Design", "Anders").unwrap();
    let set = load(&p);
    assert!(set.get("Mein Design").is_none());
    assert_eq!(
        set.get("Anders").map(|t| t.base.as_str()),
        Some(DEFAULT_APP_THEME)
    );
    // upper/lower case only
    rename_app_theme(&p, "Anders", "ANDERS").unwrap();
    assert!(load(&p).get("ANDERS").is_some());

    save_app_theme(&p, &t).unwrap();
    let e = rename_app_theme(&p, "ANDERS", "Mein Design").unwrap_err();
    assert!(
        e.message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("gibt es schon"),
        "{}",
        e.message.resolve_in(tangram_i18n::Lang::De)
    );
    assert!(rename_app_theme(&p, "Fehlt", "Neu").is_err());

    assert!(delete_app_theme(&p, "ANDERS").unwrap());
    assert!(!delete_app_theme(&p, "ANDERS").unwrap());
    assert!(load(&p).get("ANDERS").is_none());
}

#[test]
fn builtin_designs_are_protected() {
    let (_d, p) = paths("app-theme-builtin");
    let t = default_app_theme();
    assert!(save_app_theme(&p, &t).is_err());
    assert!(save_app_theme(&p, &t.copy_as("tangram hell")).is_err());
    assert!(delete_app_theme(&p, DEFAULT_APP_THEME).is_err());
    assert!(rename_app_theme(&p, LIGHT_APP_THEME, "X").is_err());
    // a file named like a built-in design is ignored with a warning
    std::fs::create_dir_all(p.app_themes_dir()).unwrap();
    std::fs::write(
        p.app_themes_dir().join("Tide Dunkel.toml"),
        "text = \"#ff0000\"\n",
    )
    .unwrap();
    let mut w = Vec::new();
    let set = AppThemeSet::load_dir(&p.app_themes_dir(), &mut w).unwrap();
    assert_eq!(w.len(), 1);
    assert_eq!(set.get(DEFAULT_APP_THEME), Some(&default_app_theme()));
    let e = validate_app_theme_name("a/b").unwrap_err();
    assert!(
        e.resolve_in(tangram_i18n::Lang::De)
            .starts_with("Der Name des App-Designs darf das Zeichen „/“")
    );
    assert!(
        e.resolve_in(tangram_i18n::Lang::En)
            .starts_with("The name of the app theme must not contain the character \"/\"")
    );
}

#[test]
fn a_broken_file_rejects_the_set() {
    let (_d, p) = paths("app-theme-broken");
    std::fs::create_dir_all(p.app_themes_dir()).unwrap();
    std::fs::write(p.app_themes_dir().join("Kaputt.toml"), "text = \"#zz\"\n").unwrap();
    assert!(AppThemeSet::load_dir(&p.app_themes_dir(), &mut Vec::new()).is_err());
}

#[test]
fn chip_colours_opacity_and_text_are_set_by_the_design() {
    // Every chip colour has a text colour of its own, and the opacity entries only count
    // their alpha; old files without them take the base values.
    let chips: Vec<AppColor> = AppColorGroup::Chips.colors().collect();
    assert!(chips.len() >= 22);
    for c in &chips {
        if c.is_opacity_only() {
            assert!(c.uses_alpha());
        } else if !c.key().ends_with("_text") {
            assert!(
                AppColor::from_key(&format!("{}_text", c.key())).is_some(),
                "{}",
                c.key()
            );
        }
    }
    let (t, w) = parse(
        "chip_ok = \"#00ff00\"\nchip_ok_text = \"#102030\"\nchip_fill_opacity = \"#ffffff80\"\nchip_ssh = \"#ff00ff\"\n",
    )
    .unwrap();
    assert!(w.is_empty(), "{w:?}");
    let p = t.resolve(None);
    assert_eq!(p.get(AppColor::ChipOk), Rgba::rgb(0x00FF00));
    assert_eq!(p.get(AppColor::ChipOkText), Rgba::rgb(0x102030));
    assert_eq!(p.get(AppColor::ChipFillOpacity).a, 0x80);
    // not set: from the base design
    let dark = builtin_app_theme(DEFAULT_APP_THEME).unwrap().resolve(None);
    assert_eq!(
        p.get(AppColor::ChipBorderOpacity),
        dark.get(AppColor::ChipBorderOpacity)
    );
    assert_eq!(
        p.get(AppColor::ChipSshText),
        dark.get(AppColor::ChipSshText)
    );
    let fill = p.get(AppColor::ChipFillOpacity);
    assert_eq!(Rgba::from_hex(&fill.to_hex()), Some(fill));
}

#[test]
fn old_german_names_are_aliases_of_the_built_in_designs() {
    // `base =` accepts the old names and stores the canonical one
    let (t, w) = parse("base = \"Tide Hell\"\n").unwrap();
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(t.base, LIGHT_APP_THEME);
    let (t, _) = parse("base = \"tangram dunkel\"\n").unwrap();
    assert_eq!(t.base, DEFAULT_APP_THEME);
    assert!(t.to_toml().contains("base = \"Tangram Dark\""));
    // lookup, built-in check and canonical name
    let set = AppThemeSet::builtin();
    assert_eq!(
        set.get("Tide Dunkel").map(|t| t.name.as_str()),
        Some("Tangram Dark")
    );
    assert_eq!(
        set.get(" tangram hell ").map(|t| t.name.as_str()),
        Some("Tangram Light")
    );
    assert!(is_builtin_app_theme("Tide Hell"));
    assert_eq!(canonical_app_theme_name("Tide Dunkel"), DEFAULT_APP_THEME);
    assert_eq!(canonical_app_theme_name(" Mein Design "), "Mein Design");
    assert_eq!(canonical_app_theme_name("Tide Dark"), DEFAULT_APP_THEME);
    assert_eq!(canonical_app_theme_name("Tide Light"), LIGHT_APP_THEME);
    assert_eq!(
        canonical_app_theme_name("Tangram Dunkel"),
        DEFAULT_APP_THEME
    );
    assert_eq!(canonical_app_theme_name("tangram hell"), LIGHT_APP_THEME);
    assert_eq!(canonical_app_theme_name("Tangram Dark"), DEFAULT_APP_THEME);
}

#[test]
fn built_in_designs_are_shown_in_the_current_language() {
    use tangram_i18n::Lang;
    let dark = default_app_theme();
    assert_eq!(dark.title().resolve_in(Lang::En), "Tangram Dark");
    assert_eq!(dark.title().resolve_in(Lang::De), "Tangram Dunkel");
    assert_eq!(
        app_theme_title("Tide Hell").resolve_in(Lang::En),
        "Tangram Light"
    );
    assert_eq!(
        app_theme_title(LIGHT_APP_THEME).resolve_in(Lang::De),
        "Tangram Hell"
    );
    // an own design keeps its name in every language
    assert_eq!(
        app_theme_title("Mein Design").resolve_in(Lang::En),
        "Mein Design"
    );
    assert_eq!(
        app_theme_title("Mein Design").resolve_in(Lang::De),
        "Mein Design"
    );
}

#[test]
fn retired_chip_colours_of_old_designs_load_without_a_warning() {
    // The chip kind "System" is gone; designs written before still load quietly.
    let (t, w) = parse(
        "chip_system = \"#112233\"\nchip_system_text = \"#445566\"\nchip_files = \"#778899\"\n",
    )
    .unwrap();
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(t.get(AppColor::ChipFiles), Some(Rgba::rgb(0x778899)));
}
