use super::*;
use crate::connview::since_text;
use crate::connview::test_support::*;
#[test]
fn confirmation_hints_name_what_the_keys_do() {
    let line = |c: &Confirm, lang| {
        crate::dialog_keys::line(&c.key_hints())
            .expect("hints")
            .resolve_in(lang)
    };
    let mut c = Confirm::delete("web");
    // The default is "Abbrechen"; Enter there keeps everything.
    assert_eq!(c.cursor, 1);
    assert_eq!(
        line(&c, tangram_i18n::Lang::En),
        "Enter: Cancel · Esc: Cancel · Tab: next"
    );
    assert_eq!(c.key(egui::Key::Enter), Some(false));
    assert_eq!(c.key(egui::Key::Tab), None);
    assert_eq!(
        line(&c, tangram_i18n::Lang::En),
        "Enter: Delete · Esc: Cancel · Tab: next"
    );
    assert_eq!(
        line(&c, tangram_i18n::Lang::De),
        "Eingabe: Löschen · Esc: Abbrechen · Tab: weiter"
    );
    assert_eq!(c.key(egui::Key::Enter), Some(true));
    assert_eq!(c.key(egui::Key::Escape), Some(false));
}

#[test]
fn confirmations_and_status_follow_the_language() {
    let c = Confirm::delete("web");
    assert!(c.text.de().contains("„web“") && c.text.de().contains("„Abbrechen“"));
    assert!(c.text.en().contains("“web”") && c.text.en().contains("“Cancel”"));
    assert_eq!(
        (c.ok_label.de(), c.ok_label.en()),
        ("Löschen".into(), "Delete".into())
    );
    let k = key("web", 22);
    let many = Confirm::remove_helper("web", &k, "~/.tangram", Some(&["a".into(), "b".into()]));
    assert!(
        many.text
            .de()
            .contains("laufen noch 2 dauerhafte Sitzungen (a, b)")
    );
    assert!(
        many.text
            .en()
            .contains("2 durable sessions are still running on web (a, b)")
    );
    let one = Confirm::remove_helper("web", &k, "~/.tangram", Some(&["a".into()]));
    assert!(
        one.text
            .en()
            .contains("A durable session is still running on web (a)")
    );
    assert_eq!(since_text(1).en(), "for 1 s");
    assert_eq!(since_text(90_000).en(), "for 1 day");
    assert_eq!(since_text(400_000).en(), "for 4 days");
}
