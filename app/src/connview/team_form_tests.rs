use super::*;
use crate::connview::multi::DeleteMany;
use crate::connview::{
    BtnAct, ConnCmd, ConnView, FileHead, MRow, Section, TeamSave, ValidateCtx, filter_manage,
    manage_items,
};
use std::sync::Arc;
use tangram_config::{
    BatchOp, LinkedFile, LinkedFiles, LinkedSet, OwnRdp, OwnSsh, PasswordBinding, TeamFile,
};
use tangram_i18n::Lang;

const DB: &str = "team:abc/db";
const APP: &str = "team:abc/app";

/// An own connection and a linked file "Team" (id `abc`) with an SSH and an RDP connection of the same name `db`
/// and an SSH connection `app`; `app` has an override (another user) with a secret bound to its old target.
fn connections() -> Connections {
    let files = LinkedFiles {
        files: vec![LinkedFile {
            id: "abc".into(),
            name: "Team".into(),
            path: "team.toml".into(),
            allow_changes: false,
            folded: false,
        }],
        bindings: vec![PasswordBinding {
            kind: TeamKind::Ssh,
            connection: APP.into(),
            target: "me@old.example.test:22".into(),
        }],
    };
    let mut c = Connections {
        linked: LinkedSet::new(files, std::path::Path::new("."), None),
        ..Connections::default()
    };
    c.own.ssh.push(OwnSsh {
        name: "mine".into(),
        host: Some("mine.example.test".into()),
        ..OwnSsh::default()
    });
    c.own.ssh.push(OwnSsh {
        name: APP.into(),
        user: Some("me".into()),
        password_secret: Some("app-pw".into()),
        ..OwnSsh::default()
    });
    let data = TeamFile {
        ssh: vec![
            OwnSsh {
                name: "db".into(),
                host: Some("db.example.test".into()),
                user: Some("ops".into()),
                port: Some(2222),
                ..OwnSsh::default()
            },
            OwnSsh {
                name: "app".into(),
                host: Some("app.example.test".into()),
                ..OwnSsh::default()
            },
        ],
        rdp: vec![OwnRdp {
            name: "db".into(),
            host: Some("win.example.test".into()),
            user: Some("admin".into()),
            clipboard: Some(false),
            ..OwnRdp::default()
        }],
        issues: Vec::new(),
    };
    c.set_linked_data(vec![("abc".into(), Arc::new(data))]);
    c
}

struct Fx {
    c: Connections,
    it: Vec<ManageItem>,
    vis: Vec<usize>,
    v: ValidateCtx,
    files: Vec<FileHead>,
}

impl Fx {
    fn new() -> Self {
        let c = connections();
        let it = manage_items(&[], &[], &c);
        let vis = filter_manage(&it, "");
        Self {
            c,
            it,
            vis,
            v: ValidateCtx {
                own_names: vec!["mine".into()],
                themes: Vec::new(),
                rdp_names: Vec::new(),
            },
            files: vec![FileHead {
                count: 3,
                id: "abc".into(),
                name: "Team".into(),
                folded: false,
                state: None,
                problem: false,
                tip: None,
                extra: Default::default(),
            }],
        }
    }

    fn cx(&self) -> ListCtx<'_> {
        ListCtx {
            open: &[],
            last: &crate::sesslast::NONE_SEEN,
            manage: &self.it,
            visible: &self.vis,
            validate: &self.v,
            connections: &self.c,
            secret_names: &[],
            rdp_known_hosts: std::path::Path::new("nonexistent-rdp-known-hosts.toml"),
            rdp_one_shot_passwords: &[],
            spread: false,
            flat: false,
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

/// The row of the connection `id` of kind `kind`.
fn row(v: &ConnView, cx: &ListCtx, id: &str, kind: ConnectionKind) -> usize {
    v.manage_rows(cx)
        .iter()
        .position(|r| {
            matches!(r, MRow::Entry { idx, .. }
                if cx.manage[*idx].entry.id == id && cx.manage[*idx].entry.kind == kind)
        })
        .unwrap()
}

fn field(f: &EditForm, id: FieldId) -> &FormField {
    f.fields.iter().find(|x| x.id == id).unwrap()
}

fn edit(fx: &Fx, id: &str, kind: ConnectionKind) -> EditForm {
    let cx = fx.cx();
    let mut v = view();
    v.manage_sel = row(&v, &cx, id, kind);
    assert!(v.activate(BtnAct::Edit, &cx).is_none());
    v.form.take().unwrap()
}

#[test]
fn the_list_shows_the_file_as_a_block_after_the_own_connections() {
    let fx = Fx::new();
    let cx = fx.cx();
    let rows = view().manage_rows(&cx);
    let MRow::Entry { idx, depth: 0 } = rows[0] else {
        panic!("{rows:?}");
    };
    assert_eq!(cx.manage[idx].entry.name, "mine");
    assert_eq!(
        rows[1],
        MRow::File {
            id: "abc".into(),
            count: 3,
            folded: false
        }
    );
    assert_eq!(rows.len(), 5);
    // Folding the block is remembered by the app (for all lists).
    let mut v = view();
    v.manage_sel = 1;
    assert_eq!(
        v.activate(BtnAct::ToggleFile, &cx),
        Some(ConnCmd::FoldFile {
            id: "abc".into(),
            folded: true
        })
    );
    assert_eq!(v.manage_rows(&cx).len(), 2);
    // While searching a folded block opens.
    v.search = "app".into();
    let vis = filter_manage(&fx.it, "app");
    let cx = ListCtx {
        visible: &vis,
        ..fx.cx()
    };
    assert_eq!(v.manage_rows(&cx).len(), 2);
    assert!(matches!(v.manage_rows(&cx)[1], MRow::Entry { .. }));
}

#[test]
fn edit_shows_the_file_values_and_saves_only_the_overrides() {
    let fx = Fx::new();
    let mut f = edit(&fx, DB, ConnectionKind::Ssh);
    assert!(f.team.is_some());
    assert!(f.name_locked());
    assert_eq!(field(&f, FieldId::Name).value, "db");
    assert_eq!(field(&f, FieldId::Host).value, "");
    assert_eq!(
        field(&f, FieldId::Host).placeholder.resolve_in(Lang::En),
        "db.example.test"
    );
    assert_eq!(
        field(&f, FieldId::Port).placeholder.resolve_in(Lang::En),
        "2222"
    );
    assert!(f.reset_position().is_some());
    // Saved under the id; an empty host keeps the one of the file.
    let i = f.fields.iter().position(|x| x.id == FieldId::User).unwrap();
    f.touch(i);
    f.fields[i].value = "me".into();
    let cx = fx.cx();
    let mut v = view();
    v.form = Some(f);
    let Some(ConnCmd::SaveTeam(save)) = v.save_form(&cx) else {
        panic!(
            "not saved: {:?}",
            v.form
                .as_ref()
                .and_then(|f| f.error.as_ref().map(|e| e.resolve_in(Lang::En)))
        );
    };
    let TeamSave::Ssh { entry, bind } = *save else {
        panic!();
    };
    assert_eq!(entry.name, DB);
    assert_eq!(entry.user.as_deref(), Some("me"));
    assert_eq!(entry.host, None);
    assert!(bind);
}

#[test]
fn reset_to_the_team_values_empties_the_override() {
    let fx = Fx::new();
    let mut f = edit(&fx, APP, ConnectionKind::Ssh);
    assert_eq!(field(&f, FieldId::User).value, "me");
    f.reset_to_team();
    assert_eq!(field(&f, FieldId::User).value, "");
    assert_eq!(field(&f, FieldId::Name).value, "app");
    let entry = f.validate(&fx.v).unwrap();
    assert!(crate::connview::is_empty_override(&entry));
}

#[test]
fn the_rdp_form_of_the_same_name_is_its_own_with_the_file_switches_as_default() {
    let fx = Fx::new();
    let f = edit(&fx, DB, ConnectionKind::Rdp);
    assert!(f.rdp.is_some());
    assert_eq!(
        field(&f, FieldId::Host).placeholder.resolve_in(Lang::En),
        "win.example.test"
    );
    // The file switches the clipboard off: that is what applies while the override says nothing.
    let clip = field(&f, FieldId::Clipboard);
    assert_eq!(clip.value, "");
    assert_eq!(clip.switch, Some(false));
    let mut f = f;
    let save = f.validate_rdp(&fx.v).unwrap();
    assert_eq!(save.entry.name, DB);
    assert!(is_empty_rdp_override(&save.entry));
}

#[test]
fn a_password_bound_to_an_old_target_is_explained_and_can_be_bound_again() {
    let fx = Fx::new();
    let f = edit(&fx, APP, ConnectionKind::Ssh);
    let meta = f.team.clone().unwrap();
    assert!(meta.stale());
    assert_eq!(meta.target.as_deref(), Some("me@app.example.test:22"));
    let text = field(&f, FieldId::PasswordSecret)
        .error
        .as_ref()
        .unwrap()
        .resolve_in(Lang::En);
    assert!(text.contains("me@old.example.test:22"), "{text}");
    assert!(text.contains("me@app.example.test:22"), "{text}");
    assert!(f.fields.iter().any(|x| x.id == FieldId::Rebind));
    // Saving without the switch leaves the old binding; with it (or a newly chosen secret) it follows.
    assert!(!may_bind(&meta, Some("app-pw"), false));
    assert!(may_bind(&meta, Some("app-pw"), true));
    assert!(may_bind(&meta, Some("other-pw"), false));
    // Without a secret the binding goes.
    assert!(may_bind(&meta, None, false));
    // A connection without a stale binding has no such switch.
    let f = edit(&fx, DB, ConnectionKind::Ssh);
    assert!(!f.fields.iter().any(|x| x.id == FieldId::Rebind));
}

#[test]
fn duplicate_makes_an_own_connection_without_the_unbound_secret() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    v.manage_sel = row(&v, &cx, APP, ConnectionKind::Ssh);
    v.activate(BtnAct::Duplicate, &cx);
    let f = v.form.take().unwrap();
    assert!(f.team.is_none());
    assert!(!f.name_locked());
    assert_eq!(field(&f, FieldId::Host).value, "app.example.test");
    assert_eq!(field(&f, FieldId::User).value, "me");
    assert_eq!(field(&f, FieldId::PasswordSecret).value, "");
    assert!(field(&f, FieldId::Name).value.starts_with("app"));
}

#[test]
fn several_chosen_across_blocks_write_overrides_and_delete_only_overrides() {
    let fx = Fx::new();
    let cx = fx.cx();
    let mut v = view();
    let mine = v
        .manage_rows(&cx)
        .iter()
        .position(|r| matches!(r, MRow::Entry { idx, .. } if cx.manage[*idx].entry.id == "mine"))
        .unwrap();
    v.click_manage(mine, false, false, &cx);
    v.click_manage(row(&v, &cx, DB, ConnectionKind::Ssh), true, false, &cx);
    v.click_manage(row(&v, &cx, DB, ConnectionKind::Rdp), true, false, &cx);
    v.click_manage(row(&v, &cx, APP, ConnectionKind::Ssh), true, false, &cx);
    assert_eq!(v.picked.len(), 4);
    v.edit_many(&cx);
    let mut f = v.form.take().unwrap();
    let i = f.fields.iter().position(|x| x.id == FieldId::Tags).unwrap();
    f.touch(i);
    f.fields[i].value = "x".into();
    let Some(ConnCmd::SaveMany { ops, .. }) = f.save_multi(&cx) else {
        panic!("{:?}", f.error.clone().map(|e| e.resolve_in(Lang::En)));
    };
    assert_eq!(ops.len(), 4, "{ops:?}");
    assert!(ops.iter().any(|o| matches!(o,
        BatchOp::Ssh { old, from_ssh_config: true, .. } if old.name == DB)));
    assert!(ops.iter().any(|o| matches!(o,
        BatchOp::RdpOverride { old, new } if old.name == DB && new.tags == ["x"])));
    // Deleting: the own one goes, of the linked ones only those with overrides, as overrides.
    let items: Vec<&ManageItem> = fx.it.iter().collect();
    let (plan, _) = DeleteMany::plan(&items);
    assert_eq!(plan.ssh, ["mine"]);
    assert_eq!(plan.team_ssh, [APP]);
    assert!(plan.team_rdp.is_empty());
    assert_eq!(
        plan.ops(),
        [
            BatchOp::RemoveSsh("mine".into()),
            BatchOp::RemoveSsh(APP.into())
        ]
    );
}
