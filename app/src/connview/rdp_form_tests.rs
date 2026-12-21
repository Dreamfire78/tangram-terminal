use super::*;
use eframe::egui;
use tangram_config::ConnectionKind;
use tangram_secrets::MemoryStore;

fn connections() -> Connections {
    let mut c = Connections::default();
    c.own.rdp.push(OwnRdp {
        name: "pc".into(),
        host: Some("pc.example.org".into()),
        port: Some(3390),
        user: Some("ich".into()),
        domain: Some("FIRMA".into()),
        keyboard_layout: Some("0x0407".into()),
        clipboard: Some(false),
        send_navigation_keys: Some(true),
        ..OwnRdp::default()
    });
    c
}

fn entry() -> ConnectionEntry {
    ConnectionEntry {
        id: "pc".into(),
        name: "pc".into(),
        source: ConnectionSource::Own,
        kind: ConnectionKind::Rdp,
        tags: Vec::new(),
        file: None,
    }
}

fn ctx() -> ValidateCtx {
    ValidateCtx {
        own_names: vec!["build".into()],
        rdp_names: vec!["pc".into()],
        themes: Vec::new(),
    }
}

fn set(f: &mut EditForm, id: FieldId, v: &str) {
    f.fields.iter_mut().find(|x| x.id == id).unwrap().value = v.to_owned();
}

fn err(f: &EditForm, id: FieldId) -> Option<String> {
    f.fields
        .iter()
        .find(|x| x.id == id)
        .unwrap()
        .error
        .as_ref()
        .map(|e| e.resolve_in(tangram_i18n::Lang::De))
}

#[test]
fn a_new_form_needs_name_and_host_and_checks_the_numbers() {
    let mut f = EditForm::new_rdp();
    assert!(f.rdp.is_some() && f.original.is_none());
    assert!(f.validate_rdp(&ctx()).is_none());
    assert!(
        err(&f, FieldId::Name).is_none(),
        "an empty name is the host"
    );
    assert!(err(&f, FieldId::Host).is_some());
    set(&mut f, FieldId::Name, "Büro PC");
    set(&mut f, FieldId::Host, "h");
    set(&mut f, FieldId::Port, "70000");
    assert!(f.validate_rdp(&ctx()).is_none());
    assert!(err(&f, FieldId::Name).unwrap().contains("Leerzeichen"));
    assert!(err(&f, FieldId::Port).is_some());
    // Name clashes with an SSH or an RDP entry.
    set(&mut f, FieldId::Name, "BUILD");
    set(&mut f, FieldId::Port, "");
    assert!(f.validate_rdp(&ctx()).is_none());
    set(&mut f, FieldId::Name, "PC");
    assert!(f.validate_rdp(&ctx()).is_none());
    set(&mut f, FieldId::Name, "neu");
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(s.entry.name, "neu");
    assert_eq!(s.entry.host.as_deref(), Some("h"));
    assert_eq!(s.entry.port, None);
    assert_eq!(s.entry.keyboard_layout, None);
    assert_eq!(s.entry.clipboard, None);
    assert_eq!(s.password, PasswordChange::Keep);
    assert_eq!(s.forget_pin, None);
}

#[test]
fn a_typed_password_without_remember_is_for_the_next_connection_only() {
    let mut f = EditForm::new_rdp();
    set(&mut f, FieldId::Name, "neu");
    set(&mut f, FieldId::Host, "h");
    set(&mut f, FieldId::Password, " geheim ");
    // No error any more: without "merken" the password is for the next connection only, nothing is stored.
    let s = f.validate_rdp(&ctx()).unwrap();
    assert!(err(&f, FieldId::Password).is_none());
    assert_eq!(s.password, PasswordChange::Keep);
    match &s.one_shot {
        OneShotChange::Set(p) => assert_eq!(p.0.as_str(), " geheim "),
        other => panic!("{other:?}"),
    }
    // With "merken" it is stored and replaces a pending one-shot password.
    set(&mut f, FieldId::Remember, SWITCH_ON);
    let s = f.validate_rdp(&ctx()).unwrap();
    // Kept as typed (not trimmed).
    match s.password {
        PasswordChange::Set(p) => assert_eq!(p.0.as_str(), " geheim "),
        other => panic!("{other:?}"),
    }
    assert_eq!(s.one_shot, OneShotChange::Clear);
    // Empty field: nothing changes.
    set(&mut f, FieldId::Password, "");
    set(&mut f, FieldId::Remember, SWITCH_OFF);
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(
        (s.password, s.one_shot),
        (PasswordChange::Keep, OneShotChange::Keep)
    );
}

#[test]
fn the_password_field_says_when_a_one_shot_password_waits() {
    let placeholder = |f: &EditForm| {
        f.fields
            .iter()
            .find(|x| x.id == FieldId::Password)
            .unwrap()
            .placeholder
            .resolve_in(tangram_i18n::Lang::De)
    };
    let f = EditForm::edit_rdp(&entry(), &connections(), false, None).with_one_shot_password(true);
    assert!(
        placeholder(&f).contains("nächste Verbindung"),
        "{}",
        placeholder(&f)
    );
    let f = EditForm::edit_rdp(&entry(), &connections(), false, None).with_one_shot_password(false);
    assert!(placeholder(&f).contains("fragen"), "{}", placeholder(&f));
}

#[test]
fn legacy_encryption_and_the_user_name_cookie_are_off_unless_switched_on() {
    let mut f = EditForm::new_rdp();
    set(&mut f, FieldId::Name, "neu");
    set(&mut f, FieldId::Host, "h");
    assert!(!switch_field(&f, FieldId::LegacySecurity).switch_on());
    assert!(!switch_field(&f, FieldId::SendUserName).switch_on());
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(
        (s.entry.legacy_security, s.entry.send_user_name),
        (None, None)
    );
    assert!(!s.entry.legacy_security_allowed() && !s.entry.sends_user_name());
    set(&mut f, FieldId::LegacySecurity, SWITCH_ON);
    set(&mut f, FieldId::SendUserName, SWITCH_ON);
    let s = f.validate_rdp(&ctx()).unwrap();
    assert!(s.entry.legacy_security_allowed() && s.entry.sends_user_name());
    // The switch texts warn about what they do.
    let text = |id| {
        switch_field(&f, id)
            .placeholder
            .resolve_in(tangram_i18n::Lang::De)
    };
    assert!(text(FieldId::LegacySecurity).contains("Unsichere"));
    assert!(text(FieldId::SendUserName).contains("Klartext"));
    // An entry with them on shows them on.
    let mut c = connections();
    c.own.rdp[0].legacy_security = Some(true);
    c.own.rdp[0].send_user_name = Some(true);
    let f = EditForm::edit_rdp(&entry(), &c, false, None);
    assert!(switch_field(&f, FieldId::LegacySecurity).switch_on());
    assert!(switch_field(&f, FieldId::SendUserName).switch_on());
}

#[test]
fn the_rdp_form_keeps_and_saves_where_new_blocks_open() {
    use tangram_config::OpenInTab;
    let mut c = connections();
    c.own.rdp[0].open_in_tab = Some(OpenInTab::Tab);
    let mut f = EditForm::edit_rdp(&entry(), &c, false, None);
    assert_eq!(f.value(FieldId::OpenInTab), "tab");
    assert_eq!(
        f.validate_rdp(&ctx()).unwrap().entry.open_in_tab,
        Some(OpenInTab::Tab)
    );
    set(&mut f, FieldId::OpenInTab, "");
    assert_eq!(f.validate_rdp(&ctx()).unwrap().entry.open_in_tab, None);
    set(&mut f, FieldId::OpenInTab, "beside");
    assert_eq!(
        f.validate_rdp(&ctx()).unwrap().entry.open_in_tab,
        Some(OpenInTab::Beside)
    );
}

#[test]
fn editing_shows_the_entry_and_keeps_unknown_keys() {
    let c = connections();
    let mut f = EditForm::edit_rdp(&entry(), &c, true, Some(("pc.example.org".into(), 3390)));
    assert_eq!(f.value(FieldId::Name), "pc");
    assert_eq!(f.value(FieldId::Port), "3390");
    assert_eq!(f.value(FieldId::Domain), "FIRMA");
    assert_eq!(f.value(FieldId::Remember), SWITCH_ON);
    assert_eq!(f.value(FieldId::Clipboard), SWITCH_OFF);
    assert_eq!(f.value(FieldId::NavKeys), SWITCH_ON);
    // A hexadecimal layout stays selectable as it is.
    assert_eq!(f.value(FieldId::Keyboard), "0x0407");
    assert!(f.fields.iter().any(|x| x.id == FieldId::Fingerprint));
    // Nothing changed: the same entry, the password stays, nothing forgotten.
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(s.entry, c.own.rdp[0]);
    assert_eq!(s.password, PasswordChange::Keep);
    assert_eq!(s.forget_pin, None);
    // Switching "merken" off forgets the password; the pin is forgotten when chosen.
    set(&mut f, FieldId::Remember, SWITCH_OFF);
    set(&mut f, FieldId::Fingerprint, SWITCH_ON);
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(s.password, PasswordChange::Forget);
    assert_eq!(s.forget_pin, Some(("pc.example.org".into(), 3390)));
    // A rename to its own name (case) is fine; the layout choices map back.
    set(&mut f, FieldId::Name, "PC");
    set(&mut f, FieldId::Keyboard, KEYBOARD_SERVER);
    set(&mut f, FieldId::Clipboard, "");
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(s.entry.name, "PC");
    assert_eq!(s.entry.keyboard_layout.as_deref(), Some("server"));
    assert_eq!(s.entry.clipboard, None);
    // The navigation switch maps back, and a new entry leaves it unset (keys stay local).
    set(&mut f, FieldId::NavKeys, SWITCH_OFF);
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(s.entry.send_navigation_keys, Some(false));
    set(&mut f, FieldId::NavKeys, "");
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(s.entry.send_navigation_keys, None);
}

#[test]
fn a_new_entry_keeps_the_navigation_keys_local() {
    let f = EditForm::edit_rdp(&entry(), &Connections::default(), false, None);
    assert_eq!(f.value(FieldId::NavKeys), "");
}

#[test]
fn no_pin_means_no_fingerprint_field() {
    let f = EditForm::edit_rdp(&entry(), &connections(), false, None);
    assert!(!f.fields.iter().any(|x| x.id == FieldId::Fingerprint));
    assert_eq!(f.value(FieldId::Remember), SWITCH_OFF);
}

#[test]
fn the_form_result_drives_the_secret_lifecycle() {
    // Create with a remembered password, rename, forget: the secret follows.
    let store = MemoryStore::new();
    let mut f = EditForm::new_rdp();
    set(&mut f, FieldId::Name, "neu");
    set(&mut f, FieldId::Host, "h");
    set(&mut f, FieldId::Password, "pw");
    set(&mut f, FieldId::Remember, SWITCH_ON);
    let s = f.validate_rdp(&ctx()).unwrap();
    crate::rdpcred::apply_password_change(Some(&store), None, "neu", &s.password).unwrap();
    assert!(crate::rdpcred::has_password(&store, "neu"));
    crate::rdpcred::apply_password_change(
        Some(&store),
        Some("neu"),
        "neuer",
        &PasswordChange::Keep,
    )
    .unwrap();
    assert!(crate::rdpcred::has_password(&store, "neuer"));
    assert!(!crate::rdpcred::has_password(&store, "neu"));
    crate::rdpcred::forget_password(Some(&store), "neuer").unwrap();
    assert!(!crate::rdpcred::has_password(&store, "neuer"));
}

#[test]
fn confirm_and_details_for_rdp_entries() {
    let mut v = ConnView::default();
    let confirm = Confirm::delete_rdp("pc", true);
    assert!(
        confirm
            .text
            .resolve_in(tangram_i18n::Lang::De)
            .contains("Passwort")
    );
    assert!(
        confirm
            .text
            .resolve_in(tangram_i18n::Lang::En)
            .contains("password")
    );
    assert_eq!(confirm.kind, ConfirmKind::DeleteRdp("pc".into()));
    v.confirm = Some(confirm);
    assert_eq!(
        v.confirm_answer(true),
        Some(ConnCmd::DeleteRdp("pc".into()))
    );
    assert_eq!(rdp_detail(None).resolve_in(tangram_i18n::Lang::De), "RDP");
    let c = connections();
    assert_eq!(
        rdp_detail(c.rdp().first()).resolve_in(tangram_i18n::Lang::De),
        "RDP · FIRMA\\ich@pc.example.org:3390"
    );
}

fn switch_field(f: &EditForm, id: FieldId) -> &FormField {
    f.fields.iter().find(|x| x.id == id).unwrap()
}

#[test]
fn two_valued_options_are_switches_with_their_effective_value() {
    let f = EditForm::new_rdp();
    for (id, default) in [
        (FieldId::Remember, false),
        (FieldId::Clipboard, true),
        (FieldId::NavKeys, false),
    ] {
        let field = switch_field(&f, id);
        assert!(field.switch.is_some() && field.choices.is_none());
        assert_eq!(field.switch_on(), default, "{id:?} shows its default");
    }
    // The values of an entry show as they are.
    let f = EditForm::edit_rdp(&entry(), &connections(), false, None);
    assert!(!switch_field(&f, FieldId::Clipboard).switch_on());
    assert!(switch_field(&f, FieldId::NavKeys).switch_on());
}

#[test]
fn an_untouched_switch_stays_empty_and_a_changed_one_is_written() {
    let mut f = EditForm::new_rdp();
    set(&mut f, FieldId::Name, "neu");
    set(&mut f, FieldId::Host, "h");
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(
        (s.entry.clipboard, s.entry.send_navigation_keys),
        (None, None)
    );
    // Space on the switch with the keyboard.
    let none = egui::Modifiers::NONE;
    f.cursor = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::Clipboard)
        .unwrap();
    f.key(egui::Key::Space, none);
    assert!(!switch_field(&f, FieldId::Clipboard).switch_on());
    assert_eq!(f.validate_rdp(&ctx()).unwrap().entry.clipboard, Some(false));
    f.key(egui::Key::Space, none);
    assert_eq!(f.validate_rdp(&ctx()).unwrap().entry.clipboard, Some(true));
    // Typed text does not reach a switch.
    f.text("x");
    assert!(switch_field(&f, FieldId::Clipboard).switch_on());
    // Backspace goes back to "untouched".
    f.key(egui::Key::Backspace, none);
    assert_eq!(f.validate_rdp(&ctx()).unwrap().entry.clipboard, None);
}

#[test]
fn no_selection_has_two_entries_with_the_same_text() {
    // Every choice shows its own text (the empty one shows the placeholder).
    let forms = vec![
        EditForm::new_rdp(),
        EditForm::edit_rdp(&entry(), &connections(), true, Some(("h".into(), 1))),
        EditForm::new_entry()
            .with_secrets(&["a".to_owned()])
            .with_themes(&["Dark".to_owned()]),
    ];
    for form in &forms {
        for f in form.fields.iter().filter(|f| f.choices.is_some()) {
            let shown: Vec<String> = f
                .choices
                .iter()
                .flatten()
                .map(|c| f.choice_text(c).resolve_in(tangram_i18n::Lang::De))
                .collect();
            let mut sorted = shown.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), shown.len(), "{:?}: {shown:?}", f.id);
        }
    }
}

#[test]
fn an_empty_name_is_the_host_and_the_groups_are_in_order() {
    let mut f = EditForm::new_rdp();
    set(&mut f, FieldId::Host, "pc7.example.org");
    let s = f.validate_rdp(&ctx()).unwrap();
    assert_eq!(s.entry.name, "pc7.example.org");
    // The host is taken by an SSH entry: the error is at the name.
    set(&mut f, FieldId::Host, "build");
    assert!(f.validate_rdp(&ctx()).is_none());
    assert!(err(&f, FieldId::Name).is_some());
    let order: Vec<FieldId> = f.fields.iter().map(|x| x.id).collect();
    assert_eq!(
        &order[..8],
        &[
            FieldId::Host,
            FieldId::User,
            FieldId::Port,
            FieldId::Name,
            FieldId::Tags,
            FieldId::Domain,
            FieldId::Password,
            FieldId::Remember,
        ]
    );
    // The keyboard layout and the switches are in "Erweitert", folded until it is opened.
    let kb = order.iter().position(|i| *i == FieldId::Keyboard).unwrap();
    let folded = EditForm::new_rdp();
    assert!(!folded.is_shown(kb));
    // A value there opens the group when the form is shown (the entry has a keyboard layout set).
    assert!(EditForm::edit_rdp(&entry(), &connections(), false, None).advanced_open);
    let mut c = connections();
    c.own.rdp[0].keyboard_layout = None;
    c.own.rdp[0].clipboard = None;
    c.own.rdp[0].send_navigation_keys = None;
    assert!(!EditForm::edit_rdp(&entry(), &c, false, None).advanced_open);
}
