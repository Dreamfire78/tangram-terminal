use super::*;
use crate::connview::test_support::*;
use crate::connview::{
    BtnAct, ConnCmd, ConnView, DURABLE_ALWAYS, DURABLE_NEVER, Section, mark_remembered,
};
/// An open form holds keys and lazy texts, so a language switch changes what it shows without
/// touching what it saves.
#[test]
fn an_open_form_follows_the_language() {
    let mut f = EditForm::new_entry();
    assert_eq!(f.title.de(), "Neue SSH-Verbindung");
    assert_eq!(f.title.en(), "New SSH connection");
    let i = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::Durable)
        .unwrap();
    f.cycle(i, true);
    let field = &f.fields[i];
    // The value is a key, not the shown text.
    assert_eq!(field.value, DURABLE_ALWAYS);
    let choice = field
        .choices
        .as_ref()
        .unwrap()
        .iter()
        .find(|c| c.value == field.value)
        .unwrap();
    assert_eq!(field.choice_text(choice).de(), "Immer dauerhaft");
    assert_eq!(field.choice_text(choice).en(), "Always durable");
    // The empty choice shows the placeholder, also in the language of the moment.
    let none = &field.choices.as_ref().unwrap()[0];
    assert_eq!(field.choice_text(none).en(), "Ask for every new shell");
    set(&mut f, FieldId::Name, "web");
    let saved = f.validate(&vctx()).unwrap();
    assert_eq!(saved.durable, Some(true));
    // An error shown before the switch is the same text in the other language afterwards.
    set(&mut f, FieldId::Name, "a b");
    assert!(f.validate(&vctx()).is_none());
    let e = f
        .fields
        .iter()
        .find(|x| x.id == FieldId::Name)
        .unwrap()
        .error
        .clone()
        .unwrap();
    assert!(e.de().starts_with("Der Name darf keine Leerzeichen"));
    assert!(e.en().starts_with("The name must not contain spaces"));
}

#[test]
fn form_validation() {
    let cx = vctx();
    let mut f = EditForm::new_entry();
    // Nothing typed: host or name is missing (reported at the host, the first field).
    assert!(f.validate(&cx).is_none());
    assert!(field(&f, FieldId::Host).error.is_some());
    assert_eq!(f.fields[f.cursor].id, FieldId::Host);

    set(&mut f, FieldId::Name, "my host");
    assert!(f.validate(&cx).is_none(), "spaces in the name");
    set(&mut f, FieldId::Name, "BUILD");
    assert!(f.validate(&cx).is_none(), "name taken (ignoring case)");
    set(&mut f, FieldId::Name, "new");
    set(&mut f, FieldId::Port, "0");
    assert!(f.validate(&cx).is_none());
    assert!(field(&f, FieldId::Port).error.is_some());
    assert_eq!(f.fields[f.cursor].id, FieldId::Port);
    set(&mut f, FieldId::Port, "70000");
    assert!(f.validate(&cx).is_none());
    set(&mut f, FieldId::Port, "2222");
    assert!(!f.advanced_open);
    set(&mut f, FieldId::Theme, "Unbekannt");
    assert!(f.validate(&cx).is_none());
    assert!(field(&f, FieldId::Theme).error.is_some());
    assert!(f.advanced_open, "an error opens the group Erweitert");
    set(&mut f, FieldId::Theme, "one half dark");
    set(&mut f, FieldId::User, "a@b");
    assert!(f.validate(&cx).is_none());
    set(&mut f, FieldId::User, " alice ");
    set(&mut f, FieldId::Host, " ");
    let e = f.validate(&cx).expect("valid");
    assert_eq!(e.name, "new");
    assert_eq!(e.port, Some(2222));
    assert_eq!(e.user.as_deref(), Some("alice"));
    assert_eq!(e.host, None, "an empty field is not stored");
    assert_eq!(e.theme.as_deref(), Some("one half dark"));
    assert!(f.fields.iter().all(|x| x.error.is_none()));
}

#[test]
fn an_empty_name_is_the_host() {
    let cx = vctx();
    let mut f = EditForm::new_entry();
    set(&mut f, FieldId::Host, "srv.example.org");
    let e = f.validate(&cx).expect("host alone is enough");
    assert_eq!(e.name, "srv.example.org");
    assert_eq!(e.host.as_deref(), Some("srv.example.org"));
    // The host is already a name of an entry: say so at the name.
    set(&mut f, FieldId::Host, "build");
    assert!(f.validate(&cx).is_none());
    let err = field(&f, FieldId::Name).error.clone().unwrap();
    assert!(err.en().contains("\u{201c}") || err.en().contains("\"build\""));
    assert_eq!(f.fields[f.cursor].id, FieldId::Name);
    // A typed name wins.
    set(&mut f, FieldId::Name, "other");
    assert_eq!(f.validate(&cx).unwrap().name, "other");
    // A host with a forbidden character cannot become a name.
    set(&mut f, FieldId::Name, "");
    set(&mut f, FieldId::Host, "a*b");
    assert!(f.validate(&cx).is_none());
    assert!(field(&f, FieldId::Name).error.is_some());
}

#[test]
fn the_form_has_groups_and_folds_the_rare_fields() {
    let mut f = EditForm::new_entry();
    let order: Vec<FieldId> = f.fields.iter().map(|x| x.id).collect();
    assert_eq!(
        &order[..8],
        &[
            FieldId::Host,
            FieldId::User,
            FieldId::Port,
            FieldId::Name,
            FieldId::Tags,
            FieldId::Identity,
            FieldId::PasswordSecret,
            FieldId::PassphraseSecret,
        ]
    );
    assert_eq!(order[8], FieldId::Advanced);
    assert!(!f.advanced_open, "an empty form starts folded");
    let at = |f: &EditForm, id| f.fields.iter().position(|x| x.id == id).unwrap();
    let shell = at(&f, FieldId::Shell);
    assert!(!f.is_shown(shell) && f.is_shown(at(&f, FieldId::Advanced)));
    // Tab skips the folded fields: from the last field of "Anmeldung" to the row "Erweitert", then the buttons.
    f.cursor = at(&f, FieldId::PassphraseSecret);
    f.key(egui::Key::Tab, egui::Modifiers::NONE);
    assert!(f.on_advanced());
    f.key(egui::Key::Tab, egui::Modifiers::NONE);
    assert_eq!(f.cursor, f.save_position());
    // Shift+Tab, Space opens "Erweitert", then Tab goes into it.
    f.key(egui::Key::Tab, egui::Modifiers::SHIFT);
    assert!(f.on_advanced());
    f.key(egui::Key::Space, egui::Modifiers::NONE);
    assert!(f.advanced_open);
    f.key(egui::Key::Tab, egui::Modifiers::NONE);
    assert_eq!(f.fields[f.cursor].id, FieldId::ProxyJump);
    // Folding while inside moves the keyboard to the row.
    f.set_advanced(false);
    assert!(f.on_advanced());
    // A value in the group opens it at the start.
    let mut c = connections();
    c.own
        .ssh
        .iter_mut()
        .find(|e| e.name == "build")
        .unwrap()
        .shell = Some("zsh".into());
    let it = items(&c);
    let build = &it.iter().find(|i| i.entry.name == "build").unwrap().entry;
    assert!(EditForm::edit(build, &c).advanced_open);
    // Enter on the row folds, it does not save.
    let mut g = EditForm::new_entry();
    g.cursor = at(&g, FieldId::Advanced);
    assert_eq!(g.key(egui::Key::Enter, egui::Modifiers::NONE), None);
    assert!(g.advanced_open);
}

#[test]
fn the_answer_of_the_key_file_dialog_fills_the_field() {
    let mut f = EditForm::new_entry();
    let (tx, rx) = std::sync::mpsc::channel();
    f.key_pick = Some(KeyPick(std::sync::Arc::new(std::sync::Mutex::new(rx))));
    // Nothing yet: the dialog is still open.
    f.poll_key_pick();
    assert!(f.key_pick.is_some() && field(&f, FieldId::Identity).value.is_empty());
    tx.send(Ok(vec![std::path::PathBuf::from("keys/id_test")]))
        .unwrap();
    f.poll_key_pick();
    assert!(f.key_pick.is_none());
    assert_eq!(
        field(&f, FieldId::Identity).value,
        std::path::Path::new("keys/id_test").display().to_string()
    );
    // A cancelled dialog (no path) leaves the field alone.
    let (tx, rx) = std::sync::mpsc::channel();
    f.key_pick = Some(KeyPick(std::sync::Arc::new(std::sync::Mutex::new(rx))));
    tx.send(Ok(Vec::new())).unwrap();
    f.poll_key_pick();
    assert!(f.key_pick.is_none());
    assert!(!field(&f, FieldId::Identity).value.is_empty());
}

#[test]
fn font_size_is_checked() {
    let cx = vctx();
    let mut f = EditForm::new_entry();
    set(&mut f, FieldId::Name, "x");
    set(&mut f, FieldId::FontSize, "2");
    assert!(f.validate(&cx).is_none());
    set(&mut f, FieldId::FontSize, "abc");
    assert!(f.validate(&cx).is_none());
    set(&mut f, FieldId::FontSize, "13,5");
    assert_eq!(f.validate(&cx).unwrap().font_size, Some(13.5));
}

#[test]
fn port_field_takes_digits_only() {
    let mut f = EditForm::new_entry();
    f.cursor = f.fields.iter().position(|x| x.id == FieldId::Port).unwrap();
    f.text("22a2 ");
    assert_eq!(field(&f, FieldId::Port).value, "222");
}

#[test]
fn editing_keeps_what_the_form_does_not_show() {
    let c = connections();
    let it = items(&c);
    let build = &it.iter().find(|i| i.entry.name == "build").unwrap().entry;
    let mut f = EditForm::edit(build, &c);
    assert_eq!(f.value(FieldId::Host), "build.example.org");
    assert!(!f.name_locked());
    set(&mut f, FieldId::User, "carol");
    let e = f.validate(&vctx()).unwrap();
    assert_eq!(e.font_size, Some(14.0), "kept");
    assert_eq!(e.user.as_deref(), Some("carol"));
    // Renaming to the own name of the entry itself is fine, to another one is not.
    set(&mut f, FieldId::Name, "BUILD");
    assert!(f.validate(&vctx()).is_some());
    set(&mut f, FieldId::Name, "db");
    assert!(f.validate(&vctx()).is_none());
}

#[test]
fn ssh_config_host_shows_its_values_as_placeholders() {
    let c = connections();
    let it = items(&c);
    let web = &it.iter().find(|i| i.entry.name == "web").unwrap().entry;
    let mut f = EditForm::edit(web, &c);
    assert!(f.name_locked());
    assert_eq!(
        f.fields[f.cursor].id,
        FieldId::Host,
        "the name cannot be edited"
    );
    let ph = |f: &EditForm, id| {
        f.fields
            .iter()
            .find(|x| x.id == id)
            .unwrap()
            .placeholder
            .de()
    };
    assert_eq!(ph(&f, FieldId::Host), "web.example.org");
    assert_eq!(ph(&f, FieldId::User), "bob");
    assert_eq!(ph(&f, FieldId::Port), "2200");
    assert_eq!(ph(&f, FieldId::ProxyJump), "jump");
    // Nothing filled in: no deviation, the entry is removed rather than written.
    let e = f.validate(&vctx()).unwrap();
    assert!(is_empty_override(&e));
    // A filled field is a deviation.
    set(&mut f, FieldId::User, "root");
    let e = f.validate(&vctx()).unwrap();
    assert!(!is_empty_override(&e));
    assert_eq!(e.name, "web");
    // Text never goes into the locked name field.
    f.cursor = f.fields.iter().position(|x| x.id == FieldId::Name).unwrap();
    f.text("x");
    assert_eq!(field(&f, FieldId::Name).value, "web");
    // The keyboard skips it.
    f.cursor = f.fields.len() + 1;
    f.key(egui::Key::Tab, egui::Modifiers::NONE);
    assert_eq!(f.fields[f.cursor].id, FieldId::Host);

    // db: deviation already stored, shown in the field.
    let db = &it.iter().find(|i| i.entry.name == "db").unwrap().entry;
    let f = EditForm::edit(db, &c);
    assert_eq!(f.value(FieldId::User), "root");
    assert_eq!(ph(&f, FieldId::Host), "db.example.org");
}

#[test]
fn theme_selection_defaults_to_standard_and_survives_a_missing_scheme() {
    let c = connections();
    let it = items(&c);
    let names = vec!["Campbell".to_owned(), "Nord".to_owned()];
    let none = egui::Modifiers::NONE;
    let vc = ValidateCtx {
        themes: names.clone(),
        ..vctx()
    };
    let theme = |f: &EditForm| {
        f.fields
            .iter()
            .position(|x| x.id == FieldId::Theme)
            .unwrap()
    };
    // New entry: "Standard" (empty), the list goes through the schemes; no free text.
    let mut f = EditForm::new_entry().with_themes(&names);
    let t = theme(&f);
    assert_eq!(f.value(FieldId::Theme), "");
    f.cursor = t;
    f.text("typed");
    assert_eq!(f.value(FieldId::Theme), "");
    f.key(egui::Key::Space, none);
    assert_eq!(f.value(FieldId::Theme), "Campbell");
    f.key(egui::Key::ArrowRight, none);
    assert_eq!(f.value(FieldId::Theme), "Nord");
    f.key(egui::Key::ArrowRight, none);
    assert_eq!(f.value(FieldId::Theme), "", "wraps to Standard");
    f.key(egui::Key::ArrowLeft, none);
    set(&mut f, FieldId::Name, "neu");
    let e = f.validate(&vc).unwrap();
    assert_eq!(e.theme.as_deref(), Some("Nord"));

    // An entry whose scheme is gone shows "Standard" without an error; saving drops it.
    let mut c2 = c.clone();
    c2.own.ssh[0].theme = Some("Gone".into());
    let name = c2.own.ssh[0].name.clone();
    let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
    let mut f = EditForm::edit(entry, &c2).with_themes(&names);
    let field = &f.fields[theme(&f)];
    assert_eq!(field.value, "");
    assert!(field.error.is_none());
    assert_eq!(f.validate(&vc).unwrap().theme, None);

    // A scheme that exists is kept (spelling of the file).
    c2.own.ssh[0].theme = Some("nord".into());
    let f = EditForm::edit(entry, &c2).with_themes(&names);
    assert_eq!(f.value(FieldId::Theme), "Nord");
}

#[test]
fn secret_selections() {
    let c = connections();
    let it = items(&c);
    let names = vec!["a".to_owned(), "b".to_owned()];
    let mut f = EditForm::new_entry().with_secrets(&names);
    let pw = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::PasswordSecret)
        .unwrap();
    f.cursor = pw;
    let none = egui::Modifiers::NONE;
    f.text("typed");
    assert_eq!(f.value(FieldId::PasswordSecret), "", "no free text");
    f.key(egui::Key::Space, none);
    assert_eq!(f.value(FieldId::PasswordSecret), "a");
    f.key(egui::Key::ArrowRight, none);
    assert_eq!(f.value(FieldId::PasswordSecret), "b");
    f.key(egui::Key::ArrowRight, none);
    assert_eq!(f.value(FieldId::PasswordSecret), "", "wraps to none");
    f.key(egui::Key::ArrowLeft, none);
    assert_eq!(f.value(FieldId::PasswordSecret), "b");
    set(&mut f, FieldId::Name, "neu");
    let e = f.validate(&vctx()).unwrap();
    assert_eq!(e.password_secret.as_deref(), Some("b"));
    assert_eq!(e.passphrase_secret, None);
    f.cursor = pw;
    f.key(egui::Key::Backspace, none);
    assert_eq!(f.validate(&vctx()).unwrap().password_secret, None);

    // An entry referring to a secret that is gone keeps it, marked.
    let mut c2 = c.clone();
    c2.own.ssh[0].password_secret = Some("gone".into());
    let name = c2.own.ssh[0].name.clone();
    let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
    let f = EditForm::edit(entry, &c2).with_secrets(&names);
    let field = f
        .fields
        .iter()
        .find(|x| x.id == FieldId::PasswordSecret)
        .unwrap();
    assert_eq!(field.value, "gone");
    assert!(field.error.as_ref().unwrap().de().contains("gone"));
    assert!(
        field
            .choices
            .as_ref()
            .unwrap()
            .iter()
            .any(|c| c.value == "gone")
    );
    // No secrets at all: the placeholder says so.
    let f = EditForm::new_entry().with_secrets(&[]);
    let field = f
        .fields
        .iter()
        .find(|x| x.id == FieldId::PasswordSecret)
        .unwrap();
    assert_eq!(
        field.placeholder.de(),
        "keins (noch keine benannten Geheimnisse angelegt)"
    );
    assert_eq!(
        field.placeholder.en(),
        "none (no named secrets created yet)"
    );
}

#[test]
fn durable_setting_has_three_choices() {
    // Ask (default, empty) / always durable / always normal; each shows and saves as itself.
    for (v, text) in [
        (None, ""),
        (Some(true), DURABLE_ALWAYS),
        (Some(false), DURABLE_NEVER),
    ] {
        // The field holds a language-neutral key, never the shown text.
        let mut c = connections();
        c.own.ssh[0].durable = v;
        let name = c.own.ssh[0].name.clone();
        let it = items(&c);
        let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
        let mut f = EditForm::edit(entry, &c);
        assert_eq!(f.value(FieldId::Durable), text);
        assert_eq!(f.validate(&vctx()).unwrap().durable, v);
        let field = f.fields.iter().find(|x| x.id == FieldId::Durable).unwrap();
        assert_eq!(field.placeholder.de(), "Bei jeder neuen Shell fragen");
        assert_eq!(field.placeholder.en(), "Ask for every new shell");
        assert_eq!(field.choices.as_ref().map(Vec::len), Some(3));
    }
}

#[test]
fn every_orphan_timeout_shows_and_saves_as_itself() {
    use tangram_config::DurableOrphan as O;
    for v in [
        None,
        Some(O::Never),
        Some(O::Day),
        Some(O::Week),
        Some(O::Month),
    ] {
        let mut c = connections();
        c.own.ssh[0].durable_orphan = v;
        let name = c.own.ssh[0].name.clone();
        let it = items(&c);
        let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
        let mut f = EditForm::edit(entry, &c);
        assert_eq!(f.value(FieldId::DurableOrphan).is_empty(), v.is_none());
        assert_eq!(f.validate(&vctx()).unwrap().durable_orphan, v);
        let field = f
            .fields
            .iter()
            .find(|x| x.id == FieldId::DurableOrphan)
            .unwrap();
        assert_eq!(field.placeholder.de(), "Nie (Standard)");
        assert_eq!(field.choices.as_ref().map(Vec::len), Some(5));
    }
}

#[test]
fn helper_update_switch_keeps_empty_empty() {
    // Untouched stays as in the file (empty, auto, ask); a click writes.
    for v in [
        None,
        Some(tangram_config::HelperUpdate::Auto),
        Some(tangram_config::HelperUpdate::Ask),
    ] {
        let mut c = connections();
        c.own.ssh[0].helper_update = v;
        let name = c.own.ssh[0].name.clone();
        let it = items(&c);
        let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
        let mut f = EditForm::edit(entry, &c);
        assert_eq!(f.validate(&vctx()).unwrap().helper_update, v);
    }
    let mut f = EditForm::new_entry();
    let at = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::HelperUpdate)
        .unwrap();
    assert!(!f.fields[at].switch_on(), "default: automatic");
    f.fields[at].set_switch(true);
    set(&mut f, FieldId::Name, "neu");
    set(&mut f, FieldId::Host, "h");
    assert_eq!(
        f.validate(&vctx()).unwrap().helper_update,
        Some(tangram_config::HelperUpdate::Ask)
    );
}

#[test]
fn where_new_blocks_open_is_a_three_way_choice_in_every_form() {
    use tangram_config::OpenInTab;
    // SSH: an untouched field stays as in the file, a choice writes (and "as in the settings" removes).
    for v in [None, Some(OpenInTab::Tab), Some(OpenInTab::Beside)] {
        let mut c = connections();
        c.own.ssh[0].open_in_tab = v;
        let name = c.own.ssh[0].name.clone();
        let it = items(&c);
        let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
        let mut f = EditForm::edit(entry, &c);
        assert_eq!(f.value(FieldId::OpenInTab), open_in_tab_text(v));
        assert_eq!(f.validate(&vctx()).unwrap().open_in_tab, v);
    }
    let mut f = EditForm::new_entry();
    set(&mut f, FieldId::Name, "neu");
    set(&mut f, FieldId::Host, "h");
    assert_eq!(f.validate(&vctx()).unwrap().open_in_tab, None);
    set(&mut f, FieldId::OpenInTab, "tab");
    assert_eq!(
        f.validate(&vctx()).unwrap().open_in_tab,
        Some(OpenInTab::Tab)
    );
    set(&mut f, FieldId::OpenInTab, "beside");
    assert_eq!(
        f.validate(&vctx()).unwrap().open_in_tab,
        Some(OpenInTab::Beside)
    );
    // The choices: as in the settings (empty), in a new tab, beside the active block.
    let choices = f
        .fields
        .iter()
        .find(|x| x.id == FieldId::OpenInTab)
        .and_then(|x| x.choices.clone())
        .unwrap();
    let values: Vec<&str> = choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(values, ["", "tab", "beside"]);
    // An entry that only has this option is more than a copy of ~/.ssh/config.
    let mut e = OwnSsh {
        name: "x".into(),
        ..OwnSsh::default()
    };
    assert!(is_empty_override(&e));
    e.open_in_tab = Some(OpenInTab::Tab);
    assert!(!is_empty_override(&e));
    // WSL: the form shows the stored value and saves it with the tags.
    let fx = Fx::new("");
    let cx = fx.cx();
    let wsl = fx.it.iter().find(|i| i.entry.name == "Ubuntu").unwrap();
    let mut form = EditForm::edit_wsl(&wsl.entry, Some(OpenInTab::Beside));
    assert_eq!(form.value(FieldId::OpenInTab), "beside");
    set(&mut form, FieldId::OpenInTab, "tab");
    let mut v = ConnView {
        form: Some(form),
        ..ConnView::default()
    };
    assert!(matches!(
        v.save_form(&cx),
        Some(ConnCmd::SaveWsl {
            open_in_tab: Some(OpenInTab::Tab),
            ..
        })
    ));
}

#[test]
fn helper_settings_can_be_switched_back() {
    // "Nie für diesen Rechner" shows in the form and can be undone there.
    let mut c = connections();
    c.own.ssh[0].helper = Some(false);
    let name = c.own.ssh[0].name.clone();
    let it = items(&c);
    let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
    let mut f = EditForm::edit(entry, &c);
    assert_eq!(f.value(FieldId::Helper), HELPER_NEVER);
    assert_eq!(f.value(FieldId::HelperUpdate), "");
    let none = egui::Modifiers::NONE;
    f.cursor = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::Helper)
        .unwrap();
    f.key(egui::Key::ArrowRight, none);
    assert_eq!(f.value(FieldId::Helper), "", "back to: ask when connecting");
    let e = f.validate(&vctx()).unwrap();
    assert_eq!(e.helper, None);
    f.key(egui::Key::ArrowLeft, none);
    f.key(egui::Key::ArrowLeft, none);
    f.cursor = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::HelperUpdate)
        .unwrap();
    f.key(egui::Key::Space, none);
    let e = f.validate(&vctx()).unwrap();
    assert_eq!(e.helper, Some(true));
    assert_eq!(e.helper_update, Some(tangram_config::HelperUpdate::Ask));
    // Other fields stay as they were.
    assert_eq!(e.host, c.own.ssh[0].host);
}

#[test]
fn remembered_password_shows_and_can_be_forgotten() {
    let mut fx = Fx::new("");
    mark_remembered(&mut fx.it, &fx.c, |_, host, port| {
        host == "build.example.org" && port == 22
    });
    let i = fx.it.iter().position(|i| i.entry.name == "build").unwrap();
    assert!(fx.it[i].remembered);
    assert!(fx.it[i].detail.de().ends_with("Passwort gemerkt"));
    assert!(fx.it[i].detail.en().ends_with("password remembered"));
    assert_eq!(fx.it.iter().filter(|i| i.remembered).count(), 1);
    let cx = fx.cx();
    let mut v = ConnView {
        section: Section::Manage,
        ..ConnView::default()
    };
    v.manage_sel = fx.vis.iter().position(|&k| k == i).unwrap();
    let b = v.buttons(&cx);
    assert_eq!(b.last().map(|b| b.act), Some(BtnAct::ForgetPassword));
    assert_eq!(
        v.activate(BtnAct::ForgetPassword, &cx),
        Some(ConnCmd::ForgetPassword("build".into()))
    );
    // Others have no such button.
    v.manage_sel = fx.vis.iter().position(|&k| k != i).unwrap();
    assert!(
        !v.buttons(&cx)
            .iter()
            .any(|b| b.act == BtnAct::ForgetPassword)
    );
    assert_eq!(v.activate(BtnAct::ForgetPassword, &cx), None);
}

#[test]
fn form_keyboard() {
    let mut f = EditForm::new_entry();
    let none = egui::Modifiers::NONE;
    // The keyboard starts on the host, the first field.
    assert_eq!(f.fields[f.cursor].id, FieldId::Host);
    f.text("abc");
    // Editing keys of a text field are egui's: the form leaves them alone.
    assert_eq!(f.key(egui::Key::Backspace, none), None);
    assert_eq!(field(&f, FieldId::Host).value, "abc");
    assert_eq!(f.key(egui::Key::Tab, none), None);
    assert_eq!(f.fields[f.cursor].id, FieldId::User);
    assert_eq!(f.key(egui::Key::Tab, egui::Modifiers::SHIFT), None);
    assert_eq!(f.cursor, 0);
    // Shift+Tab from the first field wraps to the last button.
    f.key(egui::Key::Tab, egui::Modifiers::SHIFT);
    assert_eq!(f.cursor, f.save_position() + 1);
    assert_eq!(f.key(egui::Key::Enter, none), Some(FormOutcome::Cancel));
    f.key(egui::Key::ArrowLeft, none);
    assert_eq!(f.key(egui::Key::Enter, none), Some(FormOutcome::Save));
    assert_eq!(f.key(egui::Key::Escape, none), Some(FormOutcome::Cancel));
    // Enter in any field saves (a text field, a selection).
    f.cursor = 1;
    assert_eq!(f.key(egui::Key::Enter, none), Some(FormOutcome::Save));
    f.cursor = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::PasswordSecret)
        .unwrap();
    assert_eq!(f.key(egui::Key::Enter, none), Some(FormOutcome::Save));
}
