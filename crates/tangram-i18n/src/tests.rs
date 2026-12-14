use std::path::Path;

use super::catalog::{self, Message, Seg};
use super::*;

fn catalogs_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("i18n")
}

// ----- catalogs ------------------------------------------------------------------------------

#[test]
fn shipped_catalogs_have_the_same_keys_and_placeholders_in_de_and_en() {
    let cats = catalog::load(&catalogs_dir()).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    assert!(cats.contains_key("statusbar"));
    for (area, (en, de)) in &cats {
        assert_eq!(catalog::check_pair(area, en, de), Vec::<String>::new());
        assert_eq!(
            en.keys().collect::<Vec<_>>(),
            de.keys().collect::<Vec<_>>(),
            "{area}"
        );
    }
}

#[test]
fn missing_key_and_different_placeholders_are_reported() {
    let en = catalog::parse_area("a = One {x}\nb = Two\n").unwrap();
    let de = catalog::parse_area("a = Eins {y}\n").unwrap();
    let errors = catalog::check_pair("area", &en, &de);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].contains("`b` missing in de"), "{errors:?}");
    assert!(errors[1].contains("placeholders differ"), "{errors:?}");
    let plural = catalog::parse_area("c[one] = one\nc[other] = {n} many\n").unwrap();
    let single = catalog::parse_area("c = {n} viele\n").unwrap();
    let errors = catalog::check_pair("area", &plural, &single);
    assert!(
        errors.iter().any(|e| e.contains("plural in only one")),
        "{errors:?}"
    );
}

#[test]
fn parser_reads_placeholders_escapes_and_plurals() {
    let area = catalog::parse_area(
        "# comment\n\nx = A {name}: {{literal}}\\nnext \\\\ end\ncount[one] = one file\ncount[other] = {n} files\n",
    )
    .unwrap();
    assert_eq!(
        area["x"],
        Message::Single(vec![
            Seg::Lit("A ".into()),
            Seg::Arg("name".into()),
            Seg::Lit(": {literal}\nnext \\ end".into()),
        ])
    );
    assert!(area["count"].is_plural());
    assert_eq!(area["count"].params(), vec!["n".to_owned()]);
}

#[test]
fn parser_rejects_bad_lines() {
    for bad in [
        "no equals sign",
        "Bad-Key = x",
        "type = keyword",
        "a = {unclosed",
        "a = single }",
        "a = {Bad}",
        "a = \\x",
        "a = 1\na = 2",
        "p[one] = only one form",
        "p[few] = x",
    ] {
        assert!(catalog::parse_area(bad).is_err(), "{bad}");
    }
}

#[test]
fn parameters_are_n_first_then_alphabetical() {
    let area =
        catalog::parse_area("m[one] = {zeta} {alpha}\nm[other] = {n} {alpha} {zeta}\n").unwrap();
    assert_eq!(area["m"].params(), vec!["n", "alpha", "zeta"]);
}

#[test]
fn generated_code_contains_all_three_languages() {
    let cats = catalog::load(&catalogs_dir()).unwrap();
    let code = catalog::generate(&cats);
    assert!(code.contains("pub mod statusbar {"));
    assert!(code.contains("pub fn connections(n: usize) -> crate::Text"));
    assert!(code.contains("\"Keine Verbindung\""));
    assert!(code.contains("\"[[\""));
}

// ----- texts ---------------------------------------------------------------------------------

#[test]
fn texts_resolve_in_each_language() {
    let t = t::statusbar::no_connection();
    assert_eq!(t.resolve_in(Lang::En), "No connection");
    assert_eq!(t.resolve_in(Lang::De), "Keine Verbindung");
    assert_eq!(t.resolve_in(Lang::Pseudo), "[[No connection]]");
}

#[test]
fn plural_picks_one_or_other() {
    let s = |n, l| t::statusbar::connections(n).resolve_in(l);
    assert_eq!(s(1, Lang::En), "1 connection");
    assert_eq!(s(0, Lang::En), "0 connections");
    assert_eq!(s(2, Lang::En), "2 connections");
    assert_eq!(s(1, Lang::De), "1 Verbindung");
    assert_eq!(s(3, Lang::De), "3 Verbindungen");
    assert_eq!(s(1, Lang::Pseudo), "[[1 connection]]");
}

#[test]
fn placeholders_take_values_and_nested_texts() {
    let zoom = t::statusbar::zoom(125);
    assert_eq!(zoom.resolve_in(Lang::En), "Zoom 125%");
    assert_eq!(zoom.resolve_in(Lang::De), "Zoom 125\u{a0}%");
    // Parameters are alphabetical (busy, down, up); a nested text follows the language of the outer one.
    let tip = t::statusbar::tooltip(0, Text::data("x"), t::statusbar::connections(2));
    let de = tip.resolve_in(Lang::De);
    assert!(
        de.contains("Grün gezählt: 2 Verbindungen bestehende"),
        "{de}"
    );
    assert!(de.contains("Getrennt: x"), "{de}");
    assert!(tip.resolve_in(Lang::Pseudo).contains("[[2 connections]]"));
}

#[test]
fn data_is_shown_as_it_is() {
    assert_eq!(Text::data("host-1").resolve_in(Lang::Pseudo), "host-1");
    assert_eq!(Text::data("host-1").resolve_in(Lang::De), "host-1");
}

#[test]
fn with_language_is_per_thread_and_restored() {
    with_language(Lang::De, || {
        assert_eq!(current(), Lang::De);
        assert_eq!(t::statusbar::no_connection().resolve(), "Keine Verbindung");
        with_language(Lang::Pseudo, || assert_eq!(current(), Lang::Pseudo));
        assert_eq!(current(), Lang::De);
        // Another thread does not see this thread's language.
        let other = std::thread::spawn(|| OVERRIDE.with(Cell::get))
            .join()
            .unwrap();
        assert_eq!(other, None);
    });
    assert_eq!(OVERRIDE.with(Cell::get), None);
    let caught = std::panic::catch_unwind(|| with_language(Lang::De, || panic!("boom")));
    assert!(caught.is_err());
    assert_eq!(OVERRIDE.with(Cell::get), None);
}

// ----- detection -----------------------------------------------------------------------------

#[test]
fn windows_language_ids_map_to_de_or_en() {
    for de in [0x0407, 0x0807, 0x0c07, 0x1007, 0x1407] {
        assert_eq!(lang_from_langid(de), Lang::De, "{de:#06x}");
    }
    // en-US, en-GB, fr-FR, nl-NL, ja-JP, neutral.
    for en in [0x0409, 0x0809, 0x040c, 0x0413, 0x0411, 0x0000] {
        assert_eq!(lang_from_langid(en), Lang::En, "{en:#06x}");
    }
}

#[test]
fn posix_locales_map_to_de_or_en() {
    for de in [
        "de_DE.UTF-8",
        "de",
        "de_AT@euro",
        "de_CH",
        "DE_de.utf8",
        "de-DE",
    ] {
        assert_eq!(lang_from_locale(de), Lang::De, "{de}");
    }
    for en in ["en_US.UTF-8", "C", "POSIX", "", "fr_FR", "C.UTF-8", "dexx"] {
        assert_eq!(lang_from_locale(en), Lang::En, "{en}");
    }
}

#[test]
fn posix_variables_are_read_in_order() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert_eq!(lang_from_env(env(&[("LANG", "de_DE.UTF-8")])), Lang::De);
    assert_eq!(
        lang_from_env(env(&[("LC_ALL", "en_US"), ("LANG", "de_DE")])),
        Lang::En
    );
    assert_eq!(
        lang_from_env(env(&[("LC_MESSAGES", "de_DE"), ("LANG", "en_US")])),
        Lang::De
    );
    // Empty values do not count.
    assert_eq!(
        lang_from_env(env(&[("LC_ALL", ""), ("LANG", "de_DE")])),
        Lang::De
    );
    assert_eq!(lang_from_env(env(&[])), Lang::En);
}

#[test]
fn setting_and_override_resolve_the_language() {
    let de = || Lang::De;
    let en = || Lang::En;
    assert_eq!(resolve_with(LangPref::Auto, None, de), Lang::De);
    assert_eq!(resolve_with(LangPref::Auto, None, en), Lang::En);
    assert_eq!(resolve_with(LangPref::En, None, de), Lang::En);
    assert_eq!(resolve_with(LangPref::De, None, en), Lang::De);
    assert_eq!(resolve_with(LangPref::De, Some("pseudo"), en), Lang::Pseudo);
    assert_eq!(resolve_with(LangPref::De, Some("EN"), en), Lang::En);
    // An unknown override is ignored.
    assert_eq!(resolve_with(LangPref::De, Some("fr"), en), Lang::De);
}

#[test]
fn language_codes_round_trip() {
    for l in [Lang::En, Lang::De, Lang::Pseudo] {
        assert_eq!(Lang::from_code(l.code()), Some(l));
        assert_eq!(Lang::from_index(l as u8), l);
    }
    assert_eq!(Lang::from_code("fr"), None);
}

#[test]
fn decimals_follow_the_language() {
    assert_eq!(format_decimal(1.25, 1, Lang::En), "1.2");
    assert_eq!(format_decimal(1.5, 2, Lang::De), "1,50");
    assert_eq!(format_decimal(3.0, 0, Lang::De), "3");
    let t = Text::decimal(2.5, 1);
    assert_eq!(t.resolve_in(Lang::En), "2.5");
    assert_eq!(t.resolve_in(Lang::De), "2,5");
    assert_eq!(t.resolve_in(Lang::Pseudo), "2.5");
    let nested = t::statusbar::zoom(Text::decimal(1.5, 1));
    assert_eq!(nested.resolve_in(Lang::De), "Zoom 1,5\u{a0}%");
}
