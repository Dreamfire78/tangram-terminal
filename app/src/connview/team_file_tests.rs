use super::*;
use crate::connview::{
    BtnAct, ConfirmKind, ConnView, FileHead, MRow, Section, ValidateCtx, filter_manage,
    manage_items,
};
use std::sync::Arc;
use tangram_config::{LinkedFile, LinkedFiles, LinkedSet, TeamChange, TeamFile};
use tangram_i18n::Lang;

const DB: &str = "team:abc/db";

/// Own connections `mine` (with a key, a user and a stored password) and `desk` (RDP), a linked file "Team" (id
/// `abc`, changes allowed) with SSH and RDP `db`, and a read-only file "Ro" (id `ro`) with SSH `ro1`.
fn connections() -> Connections {
    let file = |id: &str, name: &str, allow| LinkedFile {
        id: id.into(),
        name: name.into(),
        path: format!("{id}.toml"),
        allow_changes: allow,
        folded: false,
    };
    let files = LinkedFiles {
        files: vec![file("abc", "Team", true), file("ro", "Ro", false)],
        bindings: Vec::new(),
    };
    let mut c = Connections {
        linked: LinkedSet::new(files, std::path::Path::new("."), None),
        ..Connections::default()
    };
    c.own.ssh.push(OwnSsh {
        name: "mine".into(),
        host: Some("mine.example.test".into()),
        user: Some("me".into()),
        identity_file: Some("~/.ssh/id_me".into()),
        password_secret: Some("pw".into()),
        helper: Some(true),
        tags: vec!["prod".into()],
        ..OwnSsh::default()
    });
    c.own.rdp.push(OwnRdp {
        name: "desk".into(),
        host: Some("desk.example.test".into()),
        user: Some("me".into()),
        ..OwnRdp::default()
    });
    let team = TeamFile {
        ssh: vec![OwnSsh {
            name: "db".into(),
            host: Some("db.example.test".into()),
            user: Some("ops".into()),
            ..OwnSsh::default()
        }],
        rdp: vec![OwnRdp {
            name: "db".into(),
            host: Some("win.example.test".into()),
            ..OwnRdp::default()
        }],
        issues: Vec::new(),
    };
    let ro = TeamFile {
        ssh: vec![OwnSsh {
            name: "ro1".into(),
            host: Some("ro.example.test".into()),
            ..OwnSsh::default()
        }],
        ..TeamFile::default()
    };
    c.set_linked_data(vec![
        ("abc".into(), Arc::new(team)),
        ("ro".into(), Arc::new(ro)),
    ]);
    c
}

struct Fx {
    c: Connections,
    it: Vec<ManageItem>,
    vis: Vec<usize>,
    v: ValidateCtx,
    files: Vec<FileHead>,
    secrets: Vec<String>,
}

impl Fx {
    fn new() -> Self {
        let c = connections();
        let it = manage_items(&[], &[], &c);
        let vis = filter_manage(&it, "");
        let head = |id: &str, name: &str| FileHead {
            count: 1,
            id: id.into(),
            name: name.into(),
            folded: false,
            state: None,
            problem: false,
            tip: None,
            extra: Default::default(),
        };
        Self {
            c,
            it,
            vis,
            v: ValidateCtx {
                own_names: vec!["mine".into()],
                themes: Vec::new(),
                rdp_names: vec!["desk".into()],
            },
            files: vec![head("abc", "Team"), head("ro", "Ro")],
            secrets: vec!["pw".to_owned()],
        }
    }

    fn cx(&self) -> ListCtx<'_> {
        ListCtx {
            open: &[],
            manage: &self.it,
            visible: &self.vis,
            validate: &self.v,
            connections: &self.c,
            secret_names: &self.secrets,
            rdp_known_hosts: std::path::Path::new("nonexistent-rdp-known-hosts.toml"),
            rdp_one_shot_passwords: &[],
            spread: false,
            flat: true,
            superputty_folder: "",
            files: &self.files,
        }
    }
}

fn view() -> ConnView {
    ConnView {
        section: Section::Manage,
        ..ConnView::default()
    }
}

fn select(v: &mut ConnView, cx: &ListCtx, id: &str, kind: ConnectionKind) {
    v.manage_sel = v
        .manage_rows(cx)
        .iter()
        .position(|r| {
            matches!(r, MRow::Entry { idx, .. }
                if cx.manage[*idx].entry.id == id && cx.manage[*idx].entry.kind == kind)
        })
        .unwrap();
}

fn set(f: &mut EditForm, id: FieldId, value: &str) {
    f.fields.iter_mut().find(|x| x.id == id).unwrap().value = value.into();
}

fn has(f: &EditForm, id: FieldId) -> bool {
    f.fields.iter().any(|x| x.id == id)
}

#[test]
fn a_connection_of_a_file_that_may_be_changed_is_edited_for_everyone() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, DB, ConnectionKind::Ssh);
    let acts: Vec<BtnAct> = v.buttons(&cx).iter().map(|b| b.act).collect();
    assert!(acts.contains(&BtnAct::EditOverrides) && acts.contains(&BtnAct::Delete));
    v.activate(BtnAct::Edit, &cx);
    let f = v.form.as_mut().unwrap();
    assert!(!f.name_locked());
    // The form says whom it is for and has no field for a stored password.
    let applies = f
        .fields
        .iter()
        .find(|x| x.id == FieldId::AppliesTo)
        .unwrap();
    let shown = applies.choice_text(&applies.choices.as_ref().unwrap()[0]);
    assert!(shown.resolve_in(Lang::De).contains("Team"));
    assert!(!has(f, FieldId::PasswordSecret) && !has(f, FieldId::PassphraseSecret));
    assert_eq!(f.value(FieldId::Host), "db.example.test");
    set(f, FieldId::Port, "2200");
    let Some(ConnCmd::WriteTeam {
        file,
        changes,
        form,
    }) = v.save_form(&cx)
    else {
        panic!("{:?}", v.form.as_ref().map(|f| f.error.clone()));
    };
    assert_eq!(file, "abc");
    assert!(form);
    let [TeamChange::Change { base, entry }] = changes.as_slice() else {
        panic!("{changes:?}");
    };
    assert_eq!(base.name(), "db");
    let TeamEntry::Ssh(e) = entry else { panic!() };
    assert_eq!((e.name.as_str(), e.port), ("db", Some(2200)));
    // While it is written the form waits; saving again does nothing.
    assert!(v.form.as_ref().unwrap().file.as_ref().unwrap().busy);
    assert_eq!(v.save_form(&cx), None);
}

#[test]
fn only_for_me_opens_the_overrides_and_says_so() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, DB, ConnectionKind::Rdp);
    v.activate(BtnAct::EditOverrides, &cx);
    let f = v.form.as_ref().unwrap();
    assert!(f.team.is_some() && f.file.is_none());
    let applies = f
        .fields
        .iter()
        .find(|x| x.id == FieldId::AppliesTo)
        .unwrap();
    let text = applies
        .choice_text(&applies.choices.as_ref().unwrap()[0])
        .resolve_in(Lang::En);
    assert!(text.contains("only me"), "{text}");
}

#[test]
fn a_read_only_file_keeps_the_former_behaviour() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, "team:ro/ro1", ConnectionKind::Ssh);
    let acts: Vec<BtnAct> = v.buttons(&cx).iter().map(|b| b.act).collect();
    assert!(!acts.contains(&BtnAct::EditOverrides) && !acts.contains(&BtnAct::Delete));
    v.activate(BtnAct::Edit, &cx);
    let f = v.form.as_ref().unwrap();
    assert!(f.team.is_some() && f.file.is_none() && !has(f, FieldId::AppliesTo));
}

#[test]
fn delete_asks_and_removes_the_entry_as_read() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, DB, ConnectionKind::Ssh);
    v.activate(BtnAct::Delete, &cx);
    let c = v.confirm.clone().unwrap();
    assert!(matches!(c.kind, ConfirmKind::DeleteTeam { .. }));
    assert!(
        c.text.resolve_in(Lang::De).contains("für alle")
            || c.text.resolve_in(Lang::De).contains("allen")
    );
    let Some(ConnCmd::WriteTeam {
        file,
        changes,
        form,
    }) = v.confirm_answer(true)
    else {
        panic!();
    };
    assert_eq!((file.as_str(), form), ("abc", false));
    assert!(
        matches!(changes.as_slice(), [TeamChange::Remove(TeamEntry::Ssh(e))] if e.name == "db")
    );
}

#[test]
fn a_new_connection_can_go_into_a_file_but_never_with_a_stored_password() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, DB, ConnectionKind::Ssh);
    v.activate(BtnAct::New, &cx);
    let f = v.form.as_mut().unwrap();
    // The selection is in the block of "Team": the new connection is for it.
    assert_eq!(f.value(FieldId::AppliesTo), "abc");
    // Only the file that may be changed is offered.
    let choices = f
        .fields
        .iter()
        .find(|x| x.id == FieldId::AppliesTo)
        .unwrap();
    assert_eq!(choices.choices.as_ref().unwrap().len(), 2);
    set(f, FieldId::Host, "new.example.test");
    set(f, FieldId::Name, "db");
    assert_eq!(v.save_form(&cx), None, "name taken in the file");
    let f = v.form.as_mut().unwrap();
    set(f, FieldId::Name, "new");
    set(f, FieldId::PasswordSecret, "pw");
    assert_eq!(v.save_form(&cx), None, "no stored password into a file");
    let f = v.form.as_mut().unwrap();
    assert!(
        f.fields
            .iter()
            .any(|x| x.id == FieldId::PasswordSecret && x.error.is_some())
    );
    set(f, FieldId::PasswordSecret, "");
    let Some(ConnCmd::WriteTeam { changes, .. }) = v.save_form(&cx) else {
        panic!();
    };
    assert!(matches!(changes.as_slice(), [TeamChange::Add(TeamEntry::Ssh(e))] if e.name == "new"));
    // "only me" saves it as an own connection as before.
    let mut v = view();
    v.activate(BtnAct::New, &cx);
    let f = v.form.as_mut().unwrap();
    assert_eq!(f.value(FieldId::AppliesTo), "");
    set(f, FieldId::Host, "own.example.test");
    assert!(matches!(v.save_form(&cx), Some(ConnCmd::Save { .. })));
}

#[test]
fn the_copy_form_previews_and_leaves_out_what_is_personal() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, "mine", ConnectionKind::Ssh);
    let acts: Vec<BtnAct> = v.buttons(&cx).iter().map(|b| b.act).collect();
    assert!(acts.contains(&BtnAct::CopyToFile));
    v.activate(BtnAct::CopyToFile, &cx);
    let f = v.form.as_mut().unwrap();
    // The file that may be changed is chosen; the fields of a new file are hidden.
    assert_eq!(f.value(FieldId::CopyFile), "abc");
    let path_at = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::CopyPath)
        .unwrap();
    assert!(!f.is_shown(path_at));
    f.sync_file(&fx.c);
    let preview = f.fields.iter().find(|x| x.id == FieldId::Preview).unwrap();
    assert!(
        preview.value.contains("me@mine.example.test"),
        "{}",
        preview.value
    );
    // The user name switched off: the preview and the copy follow.
    f.fields
        .iter_mut()
        .find(|x| x.id == FieldId::CopyUser)
        .unwrap()
        .set_switch(false);
    f.sync_file(&fx.c);
    let preview = f.fields.iter().find(|x| x.id == FieldId::Preview).unwrap();
    assert!(!preview.value.contains("me@"), "{}", preview.value);
    let Some(ConnCmd::CopyToTeam {
        dest,
        entries,
        same,
    }) = v.save_form(&cx)
    else {
        panic!();
    };
    assert_eq!(dest, CopyDest::File("abc".into()));
    assert_eq!(same, SameName::Skip);
    let [TeamEntry::Ssh(e)] = entries.as_slice() else {
        panic!("{entries:?}");
    };
    assert_eq!(e.user, None);
    assert_eq!(e.identity_file.as_deref(), Some("~/.ssh/id_me"));
    assert_eq!((e.password_secret.as_ref(), e.helper), (None, None));
    assert_eq!(e.tags, vec!["prod".to_owned()]);
}

#[test]
fn a_copy_into_a_new_file_needs_a_path_and_names_the_block_after_it() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    let items: Vec<&ManageItem> = fx
        .it
        .iter()
        .filter(|i| i.entry.source == ConnectionSource::Own)
        .collect();
    v.copy_form(&items, &cx);
    let f = v.form.as_mut().unwrap();
    assert_eq!(
        f.fields.iter().filter(|x| x.id == FieldId::Preview).count(),
        2
    );
    set(f, FieldId::CopyFile, NEW_FILE);
    let path_at = f
        .fields
        .iter()
        .position(|x| x.id == FieldId::CopyPath)
        .unwrap();
    assert!(f.is_shown(path_at));
    assert_eq!(v.save_form(&cx), None);
    let f = v.form.as_mut().unwrap();
    set(f, FieldId::CopyPath, r"\\fs\ops\shared.toml");
    let Some(ConnCmd::CopyToTeam { dest, entries, .. }) = v.save_form(&cx) else {
        panic!();
    };
    assert_eq!(
        dest,
        CopyDest::New {
            path: r"\\fs\ops\shared.toml".into(),
            name: "shared".into()
        }
    );
    assert_eq!(entries.len(), 2);
}

#[test]
fn copies_skip_replace_or_rename_names_the_file_has() {
    let file = TeamFile {
        ssh: vec![OwnSsh {
            name: "web".into(),
            ..OwnSsh::default()
        }],
        ..TeamFile::default()
    };
    let e = |n: &str| {
        TeamEntry::Ssh(OwnSsh {
            name: n.into(),
            ..OwnSsh::default()
        })
    };
    let list = [e("web"), e("web"), e("db")];
    let skip = copy_changes(Some(&file), &list, SameName::Skip);
    assert!(skip.iter().all(|c| matches!(c, TeamChange::Add(_))));
    let replace = copy_changes(Some(&file), &list, SameName::Replace);
    assert!(matches!(replace[0], TeamChange::Put(_)));
    let rename = copy_changes(Some(&file), &list, SameName::Rename);
    let names: Vec<&str> = rename.iter().map(change_name).collect();
    assert_eq!(names, ["web-2", "web-3", "db"]);
}

#[test]
fn deleting_several_takes_the_connections_of_files_that_may_be_changed_from_their_file() {
    let fx = Fx::new();
    let items: Vec<&ManageItem> = fx.it.iter().collect();
    let (plan, _) = crate::connview::multi::DeleteMany::plan_in(&items, &fx.c);
    let names: Vec<&str> = plan.team_file.iter().map(|(_, e)| e.name()).collect();
    assert_eq!(names, ["db", "db"]);
    assert!(plan.team_file.iter().all(|(f, _)| f == "abc"));
    // The read-only file's connection has no overrides: it is skipped.
    assert!(plan.skipped.iter().any(|n| n == "ro1"));
    assert!(plan.ssh.contains(&"mine".to_owned()));
}

/// The form of several connections for the items with ids `ids`.
fn multi_form(fx: &Fx, ids: &[&str]) -> EditForm {
    let cx = fx.cx();
    let items: Vec<&ManageItem> = fx
        .it
        .iter()
        .filter(|it| ids.contains(&it.entry.id.as_str()))
        .collect();
    EditForm::multi(&items, Vec::new(), &cx)
}

/// Switches field `id` of the form of several connections on with `value`.
fn set_on(f: &mut EditForm, id: FieldId, value: &str) {
    let i = f.fields.iter().position(|x| x.id == id).unwrap();
    f.fields[i].value = value.into();
    f.touch(i);
    f.sync_multi();
}

#[test]
fn several_connections_of_files_can_be_changed_for_everyone_but_only_me_is_the_default() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut f = multi_form(&fx, &[DB]);
    // Both "db" (SSH and RDP) of file "Team": "Gilt für" is offered, "only me" chosen.
    assert_eq!(f.multi.as_ref().unwrap().files, ["Team"]);
    assert_eq!(f.value(FieldId::AppliesTo), "");
    set_on(&mut f, FieldId::Tags, "shared");
    // Only me: the overrides in connections.toml.
    assert!(matches!(
        f.clone().save_multi(&cx),
        Some(ConnCmd::SaveMany { .. })
    ));
    set(&mut f, FieldId::AppliesTo, ALL_FILES);
    let Some(ConnCmd::WriteTeamMany(writes)) = f.save_multi(&cx) else {
        panic!("{:?}", f.error);
    };
    let [(file, changes)] = writes.as_slice() else {
        panic!("{writes:?}");
    };
    assert_eq!(file, "abc");
    assert_eq!(changes.len(), 2);
    for c in changes {
        let TeamChange::Change { base, entry } = c else {
            panic!("{c:?}");
        };
        assert_eq!(base.name(), entry.name());
        let tags = match entry {
            TeamEntry::Ssh(e) => &e.tags,
            TeamEntry::Rdp(e) => &e.tags,
        };
        assert_eq!(tags, &["shared".to_owned()]);
    }
    // The form waits; saving again does nothing.
    assert!(f.multi.as_ref().unwrap().busy);
    assert_eq!(f.save_multi(&cx), None);
}

#[test]
fn several_connections_for_everyone_never_take_a_stored_password() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut f = multi_form(&fx, &[DB]);
    // Switched on while "only me" is chosen, then "everyone": the box counts for nothing any more.
    set_on(&mut f, FieldId::PasswordSecret, "pw");
    set(&mut f, FieldId::AppliesTo, ALL_FILES);
    assert_eq!(f.save_multi(&cx), None);
    assert!(f.error.is_some());
    assert!(!f.multi.as_ref().unwrap().busy);
    // With another field switched on the write goes through, without the password.
    set_on(&mut f, FieldId::Tags, "shared");
    let Some(ConnCmd::WriteTeamMany(writes)) = f.save_multi(&cx) else {
        panic!("{:?}", f.error);
    };
    assert_eq!(writes.len(), 1);
}

#[test]
fn several_connections_for_everyone_do_not_offer_the_fields_for_stored_passwords() {
    let fx = Fx::new();
    let mut f = multi_form(&fx, &[DB]);
    let shown = |f: &EditForm, id: FieldId| {
        f.fields
            .iter()
            .position(|x| x.id == id)
            .is_some_and(|i| f.is_shown(i))
    };
    // "Only me": overrides may bind a stored password.
    assert!(shown(&f, FieldId::PasswordSecret));
    set(&mut f, FieldId::AppliesTo, ALL_FILES);
    assert!(!shown(&f, FieldId::PasswordSecret) && !shown(&f, FieldId::PassphraseSecret));
    assert!(shown(&f, FieldId::Tags) && shown(&f, FieldId::User));
    assert!(
        f.hidden_for_all(
            f.fields
                .iter()
                .position(|x| x.id == FieldId::PasswordSecret)
                .unwrap()
        )
    );
    set(&mut f, FieldId::AppliesTo, "");
    assert!(shown(&f, FieldId::PasswordSecret));
}

#[test]
fn the_form_of_several_overrides_says_when_what_applies_differs() {
    let fx = Fx::new();
    let cx = fx.cx();
    // "db" has the user "ops" in its file, "ro1" none: no override anywhere, but the effective values differ.
    let items: Vec<&ManageItem> = fx
        .it
        .iter()
        .filter(|it| {
            it.entry.kind == ConnectionKind::Ssh
                && (it.entry.id == DB || it.entry.id == "team:ro/ro1")
        })
        .collect();
    assert_eq!(items.len(), 2);
    let mut f = EditForm::multi(&items, Vec::new(), &cx);
    f.sync_multi();
    let ph = |f: &EditForm, id: FieldId| {
        f.fields
            .iter()
            .find(|x| x.id == id)
            .unwrap()
            .placeholder
            .resolve_in(Lang::En)
    };
    assert_eq!(ph(&f, FieldId::User), "Different values");
    // The same value for both shows it.
    let one: Vec<&ManageItem> = items.iter().take(1).copied().collect();
    let mut f = EditForm::multi(&[one[0], one[0]], Vec::new(), &cx);
    f.sync_multi();
    assert_ne!(ph(&f, FieldId::User), "Different values");
}

#[test]
fn the_note_about_a_new_name_shows_only_once_the_name_changed() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, DB, ConnectionKind::Ssh);
    v.activate(BtnAct::Edit, &cx);
    let f = v.form.as_mut().unwrap();
    assert!(crate::connui::team_write::rename_note(f).is_none());
    set(f, FieldId::Name, "db-new");
    assert!(crate::connui::team_write::rename_note(f).is_some());
    set(f, FieldId::Name, "db");
    assert!(crate::connui::team_write::rename_note(f).is_none());
    // The hint above the form is about whom it applies to, not about names.
    let hint = crate::connui::team_write::form_hint(f, &fx.c).unwrap();
    assert!(!hint.resolve_in(Lang::En).contains("new name"));
}

#[test]
fn the_hint_of_several_files_counts_and_quotes_their_names() {
    use crate::connview::names_quoted;
    let one = names_quoted(&["Team".to_owned()]).resolve_in(Lang::En);
    assert_eq!(one, "\"Team\"");
    let two = names_quoted(&["A".to_owned(), "B".to_owned()]).resolve_in(Lang::De);
    assert_eq!(two, "„A“, „B“");
    let hint1 = tangram_i18n::t::teamwrite::hint_multi_file(
        1,
        names_quoted(&["Team".to_owned()]),
        tangram_i18n::t::connmulti::head_override(),
    )
    .resolve_in(Lang::En);
    assert!(hint1.contains("connection file \"Team\"") && !hint1.contains("files"));
    let hint2 = tangram_i18n::t::teamwrite::hint_multi_file(
        2,
        names_quoted(&["A".to_owned(), "B".to_owned()]),
        tangram_i18n::t::connmulti::head_override(),
    )
    .resolve_in(Lang::En);
    assert!(hint2.contains("connection files \"A\", \"B\""));
}

#[test]
fn the_answer_of_the_file_dialog_goes_to_the_path_of_the_new_file_in_the_copy_form() {
    let fx = Fx::new();
    let mut f = EditForm::copy_to_file(Vec::new(), Vec::new(), &fx.c, None);
    set(&mut f, FieldId::CopyFile, NEW_FILE);
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Ok(vec![std::path::PathBuf::from("share/new.toml")]))
        .unwrap();
    f.key_pick = Some(crate::connview::KeyPick(std::sync::Arc::new(
        std::sync::Mutex::new(rx),
    )));
    f.poll_key_pick();
    assert_eq!(f.value(FieldId::CopyPath), "share/new.toml");
    assert!(f.key_pick.is_none());
}

#[test]
fn a_mixed_selection_is_changed_only_for_me_and_says_why() {
    let fx = Fx::new();
    let mut f = multi_form(&fx, &[DB, "mine"]);
    let m = f.multi.as_ref().unwrap();
    assert!(m.files.is_empty() && m.mixed_files);
    assert!(!has(&f, FieldId::AppliesTo));
    // A read-only file's connection: no choice either.
    f = multi_form(&fx, &[DB, "team:ro/ro1"]);
    assert!(!has(&f, FieldId::AppliesTo));
    // Own connections only: nothing about files.
    f = multi_form(&fx, &["mine", "desk"]);
    let m = f.multi.as_ref().unwrap();
    assert!(m.files.is_empty() && !m.mixed_files);
}

#[test]
fn changes_are_grouped_by_file_in_their_order() {
    let e = |n: &str| {
        TeamChange::Remove(TeamEntry::Ssh(OwnSsh {
            name: n.into(),
            ..OwnSsh::default()
        }))
    };
    let g = by_file([
        ("b".to_owned(), e("1")),
        ("a".to_owned(), e("2")),
        ("b".to_owned(), e("3")),
    ]);
    let shape: Vec<(&str, usize)> = g.iter().map(|(f, c)| (f.as_str(), c.len())).collect();
    assert_eq!(shape, [("b", 2), ("a", 1)]);
}

#[test]
fn a_write_protected_file_is_treated_like_a_read_only_one() {
    let mut fx = Fx::new();
    fx.c.set_linked_write_protected(vec!["abc".into()]);
    assert!(!file_writable(&fx.c, "abc"));
    assert!(file_write_protected(&fx.c, "abc"));
    // "Allow changes" is off for "ro": not "write-protected", just read-only.
    assert!(!file_write_protected(&fx.c, "ro"));
    assert!(writable_files(&fx.c).is_empty());
    let cx = fx.cx();
    let mut v = view();
    select(&mut v, &cx, DB, ConnectionKind::Ssh);
    let buttons = v.buttons(&cx);
    let acts: Vec<BtnAct> = buttons.iter().map(|b| b.act).collect();
    // No "for everyone": no Delete of the entry, no "Only for me …" as a second way; Edit keeps overrides.
    assert!(!acts.contains(&BtnAct::EditOverrides) && !acts.contains(&BtnAct::Delete));
    let remove = buttons
        .iter()
        .find(|b| b.act == BtnAct::RemoveOverrides)
        .unwrap();
    assert!(!remove.enabled);
    let tip = remove.tip.as_ref().unwrap().resolve_in(Lang::En);
    assert!(tip.contains("write-protected"), "{tip}");
    // The row's menu offers neither.
    let item = fx
        .it
        .iter()
        .find(|i| i.entry.id == DB && i.entry.kind == ConnectionKind::Ssh)
        .unwrap();
    assert!(!item.menu_acts_in(&fx.c).contains(&BtnAct::Delete));
    v.activate(BtnAct::Edit, &cx);
    let f = v.form.as_ref().unwrap();
    assert!(f.team.is_some() && f.file.is_none());
}

#[test]
fn the_head_tells_whether_the_file_can_be_changed() {
    use crate::connview::FileAccess;
    let ssh_issue = tangram_config::TeamIssue::BadEntry {
        kind: tangram_config::TeamKind::Ssh,
        entry: "x".into(),
        detail: Text::data("bad".to_owned()),
    };
    let unknown = tangram_config::TeamIssue::UnknownField {
        kind: tangram_config::TeamKind::Ssh,
        entry: "y".into(),
        field: "zzz".into(),
    };
    let data = TeamFile {
        issues: vec![ssh_issue, unknown],
        ..TeamFile::default()
    };
    let access = |allow, writable| crate::linked::head_extra(allow, writable, None, None).access;
    assert_eq!(access(false, Some(true)), FileAccess::ReadOnly);
    assert_eq!(access(true, Some(true)), FileAccess::Changeable);
    assert_eq!(access(true, None), FileAccess::Changeable);
    assert_eq!(access(true, Some(false)), FileAccess::Protected);
    assert_eq!(access(false, Some(false)), FileAccess::ReadOnly);
    // Only the entry that was left out counts as skipped; the unknown field is a note.
    let extra = crate::linked::head_extra(true, Some(true), Some(&data), None);
    assert_eq!((extra.skipped, extra.notes.len()), (1, 2));
    let reason = crate::linked::head_extra(false, None, None, Some(Text::data("gone".to_owned())))
        .reason
        .unwrap()
        .resolve_in(Lang::En);
    assert!(
        reason.contains("gone") && reason.contains("Settings"),
        "{reason}"
    );
}

#[test]
fn a_linked_connection_names_its_block_in_the_source_chip() {
    let fx = Fx::new();
    let chip = |id: &str| {
        let it = fx.it.iter().find(|i| i.entry.id == id).unwrap();
        crate::connview::entry_chip(&it.entry).resolve_in(Lang::En)
    };
    assert_eq!(chip("team:ro/ro1"), "Ro");
    assert_eq!(chip("mine"), "connections.toml");
    let mut long = fx.it[0].entry.clone();
    long.source = ConnectionSource::Linked;
    long.file = Some(tangram_config::LinkedRef {
        id: "abc".into(),
        name: "A very long name of a block".into(),
    });
    assert_eq!(
        crate::connview::entry_chip(&long).resolve_in(Lang::En),
        "A very long name …"
    );
}

#[test]
fn picker_rows_show_the_target_and_the_source_only_outside_files() {
    let fx = Fx::new();
    let items = crate::picker::with_targets(
        crate::picker::items(&[], None, &[], &fx.c.entries(), &[]),
        &fx.c,
    );
    let detail = |id: &str| {
        items
            .iter()
            .find(|i| matches!(&i.choice, crate::picker::Choice::Ssh { name, .. } if name == id))
            .map(|i| i.detail.resolve_in(Lang::En))
            .unwrap()
    };
    // Own: target first, then where it is stored. Inside a block: the target only (the head names the file).
    assert_eq!(detail("mine"), "me@mine.example.test · connections.toml");
    assert_eq!(detail("team:abc/db"), "ops@db.example.test");
    // Without a user in the file the login name stands before the host.
    let ro = detail("team:ro/ro1");
    assert!(ro.ends_with("ro.example.test") && !ro.contains('·'), "{ro}");
}

#[test]
fn imported_connections_are_chosen_and_the_first_is_revealed() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    v.manage_sel = 0;
    v.select_after_import(&["Desk".to_owned(), "mine".to_owned()]);
    v.clamp(&cx);
    assert_eq!(v.picked.len(), 2, "both are chosen together");
    assert!(v.is_multi());
    let rows = v.manage_rows(&cx);
    let MRow::Entry { idx, .. } = rows[v.manage_sel] else {
        panic!("the keyboard position is on a connection");
    };
    assert!(["mine", "desk"].contains(&fx.it[idx].entry.name.as_str()));
    assert!(v.reveal && v.select_imported.is_none());
    // One imported connection is just selected.
    let mut v = view();
    v.select_after_import(&["desk".to_owned()]);
    v.clamp(&cx);
    assert!(v.picked.is_empty());
    assert_eq!(v.selected_manage(&cx).unwrap().entry.name, "desk");
    // Not there (yet): it waits a few frames, then gives up.
    let mut v = view();
    v.select_after_import(&["nope".to_owned()]);
    for _ in 0..5 {
        v.clamp(&cx);
    }
    assert!(v.select_imported.is_none() && v.picked.is_empty());
}
