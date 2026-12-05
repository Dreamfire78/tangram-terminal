use super::*;
use crate::paths::testutil::TempDir;

fn paths(tag: &str) -> (TempDir, Paths) {
    let dir = TempDir::new(tag);
    let p = Paths::in_home(&dir.0);
    (dir, p)
}

fn custom(name: &str) -> Theme {
    builtin_themes().swap_remove(0).copy_as(name)
}

fn load(paths: &Paths) -> ThemeSet {
    ThemeSet::load_dir(&paths.themes_dir(), &mut Vec::new()).unwrap()
}

#[test]
fn save_creates_the_file_and_the_set_loads_it() {
    let (_d, p) = paths("theme-save");
    let mut t = custom("Mein Schema");
    t.background = Rgb::from_u32(0x101820);
    save_theme(&p, &t).unwrap();
    assert!(p.themes_dir().join("Mein Schema.toml").is_file());
    assert_eq!(load(&p).get("mein schema"), Some(&t));
    // saving again replaces it
    t.foreground = Rgb::from_u32(0xeeeeee);
    save_theme(&p, &t).unwrap();
    assert_eq!(load(&p).get("Mein Schema"), Some(&t));
    assert!(!p.themes_dir().join("Mein Schema.toml.tmp").exists());
}

#[test]
fn copy_gets_a_new_name_and_keeps_the_colours() {
    let b = builtin_themes().swap_remove(1);
    let c = b.copy_as("  Kopie ");
    assert_eq!(c.name, "Kopie");
    assert_eq!(c.ansi, b.ansi);
    assert_eq!(c.background, b.background);
}

#[test]
fn builtin_themes_are_protected() {
    let (_d, p) = paths("theme-builtin");
    for name in ["Campbell", "campbell", "Nord"] {
        assert!(is_builtin_theme(name));
        let e = save_theme(&p, &custom(name)).unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("eingebaut"),
            "{}",
            e.message.resolve_in(tangram_i18n::Lang::De)
        );
        assert!(delete_theme(&p, name).is_err());
        assert!(rename_theme(&p, name, "Anders").is_err());
    }
    save_theme(&p, &custom("Eigen")).unwrap();
    assert!(rename_theme(&p, "Eigen", "Nord").is_err());
    assert!(!is_builtin_theme("Eigen"));
    assert!(!p.themes_dir().join("Campbell.toml").exists());
}

#[test]
fn rename_and_delete() {
    let (_d, p) = paths("theme-rename");
    save_theme(&p, &custom("A")).unwrap();
    save_theme(&p, &custom("B")).unwrap();
    rename_theme(&p, "A", "C").unwrap();
    assert!(load(&p).get("A").is_none());
    assert!(load(&p).get("C").is_some());
    // taken, missing
    assert!(
        rename_theme(&p, "C", "B")
            .unwrap_err()
            .message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("schon")
    );
    assert!(
        rename_theme(&p, "Gibtsnicht", "D")
            .unwrap_err()
            .message
            .resolve_in(tangram_i18n::Lang::De)
            .contains("gibt es nicht")
    );
    // only the case changes
    rename_theme(&p, "B", "b").unwrap();
    assert!(load(&p).get("b").is_some());
    assert!(delete_theme(&p, "C").unwrap());
    assert!(!delete_theme(&p, "C").unwrap());
    assert!(delete_theme(&p, "b").unwrap());
    assert_eq!(load(&p).iter().count(), builtin_themes().len());
}

#[test]
fn names_must_work_as_file_names() {
    for bad in [
        "",
        " ",
        " x",
        "x ",
        "a/b",
        "a\\b",
        "a:b",
        "a*b",
        "a?b",
        "a\"b",
        "a<b",
        "a>b",
        "a|b",
        "tab\tx",
        "x.",
        "CON",
        "nul",
        "Com1.txt",
        &"x".repeat(65),
    ] {
        assert!(validate_theme_name(bad).is_err(), "{bad:?}");
    }
    for good in [
        "Mein Schema",
        "Nord-2",
        "Dunkel (blau)",
        "Ärger",
        "a.b",
        "COM10",
    ] {
        assert!(validate_theme_name(good).is_ok(), "{good:?}");
    }
    let (_d, p) = paths("theme-badname");
    assert!(save_theme(&p, &custom("../evil")).is_err());
    assert!(!p.themes_dir().exists() || std::fs::read_dir(p.themes_dir()).unwrap().count() == 0);
}
