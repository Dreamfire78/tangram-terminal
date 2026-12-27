use super::*;
use crate::connview::{BtnAct, Section, ValidateCtx, filter_manage, manage_items};
use eframe::egui::{Key, Modifiers};
use tangram_config::{ConnectionEntry, Connections, OwnConnections, SshConfig, WslDistribution};
use tangram_i18n::Lang;

/// Invented connections: two own SSH hosts (web1 with two tags), two hosts of `~/.ssh/config` (beta with a
/// deviation), two RDP connections, a WSL distribution and a local shell.
fn connections() -> Connections {
    let ssh = SshConfig::parse_str(
        "Host alpha\n HostName alpha.example.test\nHost beta\n HostName beta.example.test\n",
        std::path::Path::new("."),
        std::path::Path::new("."),
    );
    let own = OwnConnections {
        ssh: vec![
            OwnSsh {
                name: "web1".into(),
                host: Some("web1.example.test".into()),
                user: Some("ops".into()),
                theme: Some("Gone Scheme".into()),
                tags: vec!["prod".into(), "web".into()],
                ..OwnSsh::default()
            },
            OwnSsh {
                name: "web2".into(),
                host: Some("web2.example.test".into()),
                user: Some("ops".into()),
                font_size: Some(12.0),
                tags: vec!["web".into()],
                ..OwnSsh::default()
            },
            OwnSsh {
                name: "beta".into(),
                user: Some("me".into()),
                ..OwnSsh::default()
            },
        ],
        rdp: vec![
            OwnRdp {
                name: "pc1".into(),
                host: Some("pc1.example.test".into()),
                tags: vec!["lab".into()],
                ..OwnRdp::default()
            },
            OwnRdp {
                name: "pc2".into(),
                host: Some("pc2.example.test".into()),
                ..OwnRdp::default()
            },
        ],
        ..OwnConnections::default()
    };
    Connections {
        ssh_config: ssh,
        own,
        ..Connections::default()
    }
}

struct Fx {
    c: Connections,
    it: Vec<ManageItem>,
    vis: Vec<usize>,
    v: ValidateCtx,
    flat: bool,
}

impl Fx {
    fn new(search: &str) -> Self {
        let c = connections();
        let mut it = manage_items(&[], &[WslDistribution::new("Ubuntu", true)], &c);
        it.push(ManageItem {
            entry: ConnectionEntry {
                id: "pwsh".into(),
                name: "PowerShell".into(),
                source: ConnectionSource::Local,
                kind: ConnectionKind::Local,
                tags: Vec::new(),
                file: None,
            },
            detail: Text::data(String::new()),
            remembered: false,
            unused: Vec::new(),
            overridden: false,
        });
        let vis = filter_manage(&it, search);
        Self {
            c,
            it,
            vis,
            v: ValidateCtx {
                own_names: vec!["web1".into(), "web2".into(), "beta".into()],
                themes: vec!["One Half Dark".into()],
                rdp_names: vec!["pc1".into(), "pc2".into()],
            },
            flat: false,
        }
    }

    fn search(&mut self, s: &str) {
        self.vis = filter_manage(&self.it, s);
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
            flat: self.flat,
            superputty_folder: "",
            files: &[],
        }
    }
}

fn view() -> ConnView {
    ConnView {
        section: Section::Manage,
        ..ConnView::default()
    }
}

/// The rows of the list as names (`#tag` for a tag row).
fn rows(v: &ConnView, cx: &ListCtx) -> Vec<String> {
    v.manage_rows(cx)
        .iter()
        .map(|r| match r {
            MRow::Tag { name, .. } => format!("#{name}"),
            MRow::Entry { idx, .. } => cx.manage[*idx].entry.name.clone(),
            MRow::File { id, .. } => format!("@{id}"),
        })
        .collect()
}

fn row_of(v: &ConnView, cx: &ListCtx, name: &str) -> usize {
    rows(v, cx).iter().position(|r| r == name).unwrap()
}

fn picked(v: &ConnView, cx: &ListCtx) -> Vec<String> {
    let mut v: Vec<String> = v
        .picked_items(cx)
        .iter()
        .map(|i| i.entry.name.clone())
        .collect();
    v.sort();
    v
}

const CTRL: Modifiers = Modifiers::CTRL;
const SHIFT: Modifiers = Modifiers::SHIFT;

#[test]
fn ctrl_and_shift_choose_like_the_explorer_and_tag_rows_do_not_count() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    // Without tags first, then one section per tag.
    let all = rows(&v, &cx);
    assert_eq!(all[..3], ["Ubuntu", "alpha", "beta"], "{all:?}");
    let alpha = row_of(&v, &cx, "alpha");
    v.click_manage(alpha, false, false, &cx);
    assert!(!v.is_multi());
    // Ctrl adds.
    let beta = row_of(&v, &cx, "beta");
    v.click_manage(beta, true, false, &cx);
    assert_eq!(picked(&v, &cx), ["alpha", "beta"]);
    assert!(v.is_multi());
    // Ctrl again takes out; one left is the plain selection on its row.
    v.click_manage(beta, true, false, &cx);
    assert!(v.picked.is_empty());
    assert_eq!(v.manage_sel, alpha);
    // Shift: the range from the connection chosen last (beta) to the first row of section "lab", without the
    // tag rows.
    let lab = row_of(&v, &cx, "#lab");
    v.click_manage(lab + 1, false, true, &cx);
    let range: Vec<String> = all[beta..=lab + 1]
        .iter()
        .filter(|r| !r.starts_with('#'))
        .cloned()
        .collect();
    let mut got = picked(&v, &cx);
    got.sort();
    let mut want = range;
    want.sort();
    assert_eq!(got, want);
    // A plain click: back to one.
    v.click_manage(alpha, false, false, &cx);
    assert!(v.picked.is_empty());
}

#[test]
fn a_connection_under_two_tags_counts_once_and_is_marked_twice() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    let r = v.manage_rows(&cx);
    let web1_rows: Vec<usize> = (0..r.len())
        .filter(|&i| matches!(&r[i], MRow::Entry { idx, .. } if cx.manage[*idx].entry.id == "web1"))
        .collect();
    assert_eq!(web1_rows.len(), 2);
    v.click_manage(row_of(&v, &cx, "alpha"), false, false, &cx);
    v.click_manage(web1_rows[0], true, false, &cx);
    assert_eq!(v.picked.len(), 2);
    assert!(v.row_picked(&r, web1_rows[1], &cx));
    // The check box of the other row takes it out again.
    v.click_check(web1_rows[1], &cx);
    assert!(!v.row_picked(&r, web1_rows[0], &cx));
}

#[test]
fn ctrl_click_on_a_tag_chooses_all_of_it() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    let web = row_of(&v, &cx, "#web");
    v.click_manage(row_of(&v, &cx, "alpha"), false, false, &cx);
    v.click_manage(web, true, false, &cx);
    assert_eq!(picked(&v, &cx), ["alpha", "web1", "web2"]);
    // Folded, the section says how many of it are chosen.
    v.toggle_tag("web", None);
    assert_eq!(v.tag_picked("web", None, &cx), 2);
    // Again: all of the tag go out.
    let web = row_of(&v, &cx, "#web");
    v.click_manage(web, true, false, &cx);
    assert!(v.picked.is_empty());
    assert_eq!(
        v.selected_manage(&cx).map(|i| i.entry.id.as_str()),
        Some("alpha")
    );
}

#[test]
fn what_the_search_hides_drops_out_and_the_rest_survives_a_reload() {
    let mut fx = Fx::new("");
    let mut v = view();
    {
        let cx = fx.cx();
        v.select_all(&cx);
        assert_eq!(v.picked.len(), cx.manage.len());
    }
    fx.search("web");
    {
        let cx = fx.cx();
        v.clamp(&cx);
        assert_eq!(picked(&v, &cx), ["web1", "web2"]);
    }
    // A reload (a fresh list with the same connections) keeps the selection, also flat.
    let mut fx = Fx::new("web");
    fx.flat = true;
    let cx = fx.cx();
    v.clamp(&cx);
    assert_eq!(picked(&v, &cx), ["web1", "web2"]);
    assert_eq!(rows(&v, &cx), ["web1", "web2"]);
    // What is gone falls away.
    let mut gone = Fx::new("web");
    gone.it.retain(|i| i.entry.id != "web2");
    gone.vis = filter_manage(&gone.it, "web");
    let cx = gone.cx();
    v.clamp(&cx);
    assert_eq!(picked(&v, &cx), ["web1"]);
}

#[test]
fn keys_extend_move_switch_and_clear() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    v.key(Key::Home, Modifiers::NONE, &cx);
    v.key(Key::ArrowDown, SHIFT, &cx);
    assert_eq!(picked(&v, &cx), ["Ubuntu", "alpha"]);
    // Ctrl+Arrow moves only the keyboard position; Ctrl+Space adds the row.
    v.key(Key::ArrowDown, CTRL, &cx);
    v.key(Key::ArrowDown, CTRL, &cx);
    assert_eq!(v.picked.len(), 2);
    v.key(Key::Space, CTRL, &cx);
    assert_eq!(v.picked.len(), 3);
    // Esc first clears the selection, the search stays.
    v.search = "x".into();
    v.key(Key::Escape, Modifiers::NONE, &cx);
    assert!(v.picked.is_empty());
    assert_eq!(v.search, "x");
    // Ctrl+A: all shown.
    v.search.clear();
    v.key(Key::A, CTRL, &cx);
    assert_eq!(v.picked.len(), cx.visible.len());
    // An arrow alone: one again.
    v.key(Key::ArrowUp, Modifiers::NONE, &cx);
    assert!(v.picked.is_empty());
}

#[test]
fn ctrl_a_and_delete_leave_the_list_alone_while_the_search_has_text() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    v.key(Key::Home, Modifiers::NONE, &cx);
    v.search = "a".into();
    v.key(Key::A, CTRL, &cx);
    assert!(v.picked.is_empty(), "Ctrl+A is for the text of the search");
    assert!(v.confirm.is_none());
    v.key(Key::Delete, Modifiers::NONE, &cx);
    assert!(
        v.confirm.is_none(),
        "Delete asks nothing while the search has text"
    );
    assert_eq!(v.search, "a");
    // The list has the keys again once the search is empty.
    v.search.clear();
    v.key(Key::A, CTRL, &cx);
    assert_eq!(v.picked.len(), cx.visible.len());
}

#[test]
fn second_ctrl_a_in_the_search_chooses_the_connections_found() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    v.search = "a".into();
    // The first Ctrl+A marks the text only (the field reports it at the next drawing): nothing is chosen.
    v.key(Key::A, CTRL, &cx);
    assert!(!v.select_found_from_search(&cx), "text not marked yet");
    assert!(v.picked.is_empty());
    // The text is all marked now: the second one chooses all shown.
    v.search_all_marked = true;
    assert!(v.select_found_from_search(&cx));
    assert_eq!(v.picked.len(), cx.visible.len());
    // Delete only edits the text; it asks nothing.
    v.key(Key::Delete, Modifiers::NONE, &cx);
    assert!(v.confirm.is_none());
    // A key or click in between unmarks the text (the field reports it): no effect.
    v.picked.clear();
    v.search_all_marked = false;
    assert!(!v.select_found_from_search(&cx));
    assert!(v.picked.is_empty());
    // An empty search has no text to mark: one Ctrl+A in the field chooses all shown
    // (Delete never reaches the view from the field: `conn_key` leaves it to the text).
    v.picked.clear();
    v.search.clear();
    v.search_all_marked = false;
    assert!(v.select_found_from_search(&cx));
    assert_eq!(v.picked.len(), cx.visible.len());
}

#[test]
fn ctrl_arrow_from_one_keeps_it_chosen_for_the_buttons() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    v.key(Key::Home, Modifiers::NONE, &cx);
    v.key(Key::ArrowDown, CTRL, &cx);
    assert_eq!(
        v.selected_manage(&cx).map(|i| i.entry.id.as_str()),
        Some("Ubuntu")
    );
}

#[test]
fn buttons_name_the_count_and_keep_what_is_for_one_disabled() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    v.click_manage(row_of(&v, &cx, "alpha"), false, false, &cx);
    v.click_manage(row_of(&v, &cx, "pc2"), true, false, &cx);
    v.click_manage(row_of(&v, &cx, "Ubuntu"), true, false, &cx);
    let b = v.buttons(&cx);
    let acts: Vec<BtnAct> = b.iter().map(|b| b.act).collect();
    assert!(acts.contains(&BtnAct::EditMany));
    assert!(acts.contains(&BtnAct::DeleteMany));
    assert!(acts.contains(&BtnAct::ClearSelection));
    // The place of "Edit" and "Delete" is taken by the buttons for the selection; connecting is for one.
    for one in [BtnAct::Edit, BtnAct::Delete, BtnAct::ForgetPassword] {
        assert!(!acts.contains(&one));
    }
    assert!(b.iter().any(|b| b.act == BtnAct::Connect && !b.enabled));
    let edit = b.iter().find(|b| b.act == BtnAct::EditMany).unwrap();
    assert_eq!(edit.label.resolve_in(Lang::De), "3 bearbeiten …");
    assert_eq!(edit.label.resolve_in(Lang::En), "Edit 3 …");
    // Only the local shell and a host of ~/.ssh/config without deviations: nothing to delete.
    let mut v = view();
    v.click_manage(row_of(&v, &cx, "alpha"), false, false, &cx);
    v.click_manage(row_of(&v, &cx, "PowerShell"), true, false, &cx);
    let b = v.buttons(&cx);
    let del = b.iter().find(|b| b.act == BtnAct::DeleteMany).unwrap();
    assert!(!del.enabled && del.tip.is_some());
    // The Delete key does nothing then.
    assert!(v.key(Key::Delete, Modifiers::NONE, &cx).is_none());
    assert!(v.confirm.is_none());
}

#[test]
fn the_form_shows_only_the_fields_all_kinds_have() {
    use FieldId as F;
    let ssh_rdp = common_fields(&[ConnectionKind::Ssh, ConnectionKind::Rdp]);
    assert_eq!(
        ssh_rdp,
        [F::User, F::Port, F::Tags, F::PasswordSecret, F::OpenInTab]
    );
    assert_eq!(
        common_fields(&[ConnectionKind::Rdp, ConnectionKind::Wsl]),
        [F::Tags, F::OpenInTab]
    );
    let ssh = common_fields(&[ConnectionKind::Ssh]);
    for never in [F::Name, F::Host, F::Password, F::Remember, F::Fingerprint] {
        assert!(!ssh.contains(&never));
        assert!(!common_fields(&[ConnectionKind::Rdp]).contains(&never));
    }
}

/// The form of the connections `names`.
fn form_of(fx: &Fx, names: &[&str]) -> EditForm {
    let cx = fx.cx();
    let mut v = view();
    for (k, n) in names.iter().enumerate() {
        v.click_manage(row_of(&v, &cx, n), k > 0, false, &cx);
    }
    v.edit_many(&cx);
    v.form.take().unwrap()
}

fn idx(f: &EditForm, id: FieldId) -> usize {
    f.fields.iter().position(|x| x.id == id).unwrap()
}

fn set(f: &mut EditForm, id: FieldId, value: &str) {
    let i = idx(f, id);
    f.touch(i);
    f.fields[i].value = value.into();
}

fn ops_of(cmd: Option<ConnCmd>) -> Vec<BatchOp> {
    match cmd {
        Some(ConnCmd::SaveMany { ops, .. }) => ops,
        other => panic!("{other:?}"),
    }
}

#[test]
fn unchanged_fields_write_nothing_and_show_the_common_value() {
    let fx = Fx::new("");
    let mut f = form_of(&fx, &["web1", "web2"]);
    // Both have the user "ops"; the font sizes differ.
    assert_eq!(f.fields[idx(&f, FieldId::User)].value, "ops");
    assert_eq!(f.fields[idx(&f, FieldId::FontSize)].value, "");
    assert_eq!(
        f.fields[idx(&f, FieldId::FontSize)]
            .placeholder
            .resolve_in(Lang::De),
        "Verschiedene Werte"
    );
    assert!(f.save_multi(&fx.cx()).is_none());
    assert_eq!(
        f.error.as_ref().map(|e| e.resolve_in(Lang::En)).as_deref(),
        Some("No field is checked to overwrite for all: there is nothing to save.")
    );
}

#[test]
fn only_the_switched_on_field_changes_and_empty_removes_it() {
    let fx = Fx::new("");
    let mut f = form_of(&fx, &["web1", "web2", "beta", "alpha"]);
    set(&mut f, FieldId::Port, "2222");
    let ops = ops_of(f.save_multi(&fx.cx()));
    assert_eq!(ops.len(), 4);
    for op in &ops {
        let BatchOp::Ssh { old, new, .. } = op else {
            panic!("{op:?}");
        };
        // Only the port differs: the stale theme of web1 and the tags stay as they were.
        assert_eq!(
            **new,
            OwnSsh {
                port: Some(2222),
                ..(**old).clone()
            }
        );
    }
    // alpha (no deviations yet) gets an entry; the hosts of ~/.ssh/config are marked as such.
    assert!(ops.iter().any(
        |o| matches!(o, BatchOp::Ssh { old, from_ssh_config: true, .. } if old.name == "alpha")
    ));
    assert!(ops.iter().any(
        |o| matches!(o, BatchOp::Ssh { old, from_ssh_config: false, .. } if old.name == "web1")
    ));
    // Switched on and empty: the user is removed from all.
    let mut f = form_of(&fx, &["web1", "beta"]);
    set(&mut f, FieldId::User, "");
    f.sync_multi();
    let ph = f.fields[idx(&f, FieldId::User)]
        .placeholder
        .resolve_in(Lang::De);
    assert!(ph.starts_with("Wird bei allen entfernt – "), "{ph}");
    let ops = ops_of(f.save_multi(&fx.cx()));
    for op in &ops {
        let BatchOp::Ssh { new, .. } = op else {
            panic!("{op:?}");
        };
        assert_eq!(new.user, None);
    }
}

#[test]
fn switching_a_field_off_shows_the_common_value_again() {
    let fx = Fx::new("");
    let mut f = form_of(&fx, &["web1", "web2"]);
    let u = idx(&f, FieldId::User);
    assert_eq!(f.override_of(u), Some(false));
    f.cursor = u;
    f.text("x");
    assert_eq!(f.override_of(u), Some(true));
    assert_eq!(f.fields[u].value, "opsx");
    f.toggle_override(u);
    assert_eq!(f.override_of(u), Some(false));
    assert_eq!(f.fields[u].value, "ops");
}

#[test]
fn tags_are_added_removed_or_replaced() {
    let fx = Fx::new("");
    let tags_after = |mode: &str, typed: &str| -> Vec<(String, Vec<String>)> {
        let mut f = form_of(&fx, &["web1", "web2", "pc1"]);
        let m = idx(&f, FieldId::TagMode);
        f.fields[m].value = mode.into();
        f.sync_multi();
        set(&mut f, FieldId::Tags, typed);
        ops_of(f.save_multi(&fx.cx()))
            .into_iter()
            .map(|op| match op {
                BatchOp::Ssh { new, .. } => (new.name.clone(), new.tags.clone()),
                BatchOp::Rdp { new, .. } => (new.name.clone(), new.tags.clone()),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        tags_after("add", "Prod new"),
        vec![
            ("web1".into(), s(&["prod", "web", "new"])),
            ("web2".into(), s(&["web", "Prod", "new"])),
            ("pc1".into(), s(&["lab", "Prod", "new"])),
        ]
    );
    assert_eq!(
        tags_after("remove", "WEB"),
        vec![("web1".into(), s(&["prod"])), ("web2".into(), Vec::new())]
    );
    assert_eq!(
        tags_after("replace", "x"),
        vec![
            ("web1".into(), s(&["x"])),
            ("web2".into(), s(&["x"])),
            ("pc1".into(), s(&["x"])),
        ]
    );
    // Replace with nothing: no tags at all.
    assert!(tags_after("replace", "").iter().all(|(_, t)| t.is_empty()));
}

#[test]
fn an_error_at_one_connection_writes_nothing_and_names_it() {
    let fx = Fx::new("");
    // "a@b" is a valid RDP user but not an SSH user.
    let mut f = form_of(&fx, &["pc1", "web1"]);
    set(&mut f, FieldId::User, "a@b");
    assert!(f.save_multi(&fx.cx()).is_none());
    let e = f.error.as_ref().unwrap().resolve_in(Lang::De);
    assert!(
        e.contains("„web1“") && e.starts_with("Nichts gespeichert"),
        "{e}"
    );
    let u = idx(&f, FieldId::User);
    assert!(f.fields[u].error.is_some());
    assert_eq!(f.cursor, u);
}

#[test]
fn local_shells_and_putty_are_skipped_and_wsl_changes_only_its_tags() {
    let fx = Fx::new("");
    let mut f = form_of(&fx, &["PowerShell", "Ubuntu", "web2"]);
    let m = f.multi.as_ref().unwrap();
    assert_eq!(m.skipped, vec!["PowerShell".to_string()]);
    assert!(m.mixed_kinds);
    let ids: Vec<FieldId> = m.fields.iter().map(|f| f.id).collect();
    assert_eq!(ids, [FieldId::Tags, FieldId::OpenInTab]);
    set(&mut f, FieldId::Tags, "lab");
    let cmd = f.save_multi(&fx.cx());
    let Some(ConnCmd::SaveMany { ops, skipped }) = cmd else {
        panic!("{cmd:?}");
    };
    assert_eq!(skipped, 1);
    assert!(ops.contains(&BatchOp::Wsl {
        name: "Ubuntu".into(),
        old: (Vec::new(), None),
        new: (vec!["lab".into()], None),
    }));
}

#[test]
fn the_delete_question_names_everything() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    v.click_manage(row_of(&v, &cx, "alpha"), false, false, &cx);
    for n in ["beta", "web2", "pc2", "PowerShell"] {
        v.click_manage(row_of(&v, &cx, n), true, false, &cx);
    }
    let mut items: Vec<ManageItem> = v.picked_items(&cx).into_iter().cloned().collect();
    // pc2 has a remembered password.
    for it in &mut items {
        it.remembered = it.entry.id == "pc2";
    }
    let refs: Vec<&ManageItem> = items.iter().collect();
    let (plan, remembered) = DeleteMany::plan(&refs);
    assert_eq!(plan.ssh, ["web2"]);
    assert_eq!(plan.overrides, ["beta"]);
    assert_eq!(plan.rdp, ["pc2"]);
    assert_eq!(plan.skipped, ["alpha", "PowerShell"]);
    assert!(remembered);
    assert_eq!(
        plan.ops(),
        [
            BatchOp::RemoveSsh("web2".into()),
            BatchOp::RemoveSsh("beta".into()),
            BatchOp::RemoveRdp("pc2".into()),
        ]
    );
    let c = Confirm::delete_many(plan.clone(), remembered);
    assert_eq!(c.cursor, 1, "Abbrechen is the default");
    let de = c.text.resolve_in(Lang::De);
    assert!(
        de.contains("2 Verbindungen aus connections.toml löschen: web2, pc2"),
        "{de}"
    );
    assert!(
        de.contains("Bei 1 Host aus ~/.ssh/config werden nur die Abweichungen entfernt"),
        "{de}"
    );
    assert!(de.contains("RDP-Passwörter werden mitgelöscht"), "{de}");
    assert!(
        de.contains("Übersprungen, hier nicht löschbar: alpha, PowerShell"),
        "{de}"
    );
    // The answer runs exactly this plan.
    let mut v = view();
    v.confirm = Some(c);
    assert_eq!(v.confirm_answer(true), Some(ConnCmd::DeleteMany(plan)));
}

#[test]
fn long_name_lists_are_cut() {
    let names: Vec<String> = (1..=13).map(|i| format!("h{i}")).collect();
    assert_eq!(
        names_text(&names).resolve_in(Lang::De),
        "h1, h2, h3, h4, h5, h6, h7, h8, h9, h10 und 3 weitere"
    );
}

#[test]
fn a_single_connection_keeps_its_buttons() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    v.click_manage(row_of(&v, &cx, "web2"), false, false, &cx);
    let acts: Vec<BtnAct> = v.buttons(&cx).iter().map(|b| b.act).collect();
    assert!(acts.contains(&BtnAct::Edit) && acts.contains(&BtnAct::Delete));
    assert!(!acts.contains(&BtnAct::EditMany));
}

/// The kind of place a button of the row of "Verwalten" has: the same eight places whatever is chosen.
fn place(act: BtnAct) -> usize {
    match act {
        BtnAct::Connect | BtnAct::OpenAll => 0,
        BtnAct::Edit | BtnAct::EditMany | BtnAct::Adopt => 1,
        BtnAct::Delete | BtnAct::DeleteMany | BtnAct::RemoveOverrides => 2,
        BtnAct::New => 3,
        BtnAct::NewRdp => 4,
        BtnAct::CopyToFile => 5,
        BtnAct::Import => 6,
        BtnAct::LinkFile => 7,
        other => panic!("{other:?} is not a fixed place"),
    }
}

#[test]
fn the_button_row_keeps_its_places_for_every_choice() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let check = |v: &ConnView, what: &str| {
        let b = v.buttons(&cx);
        let places: Vec<usize> = b.iter().take(8).map(|b| place(b.act)).collect();
        assert_eq!(places, (0..8).collect::<Vec<_>>(), "{what}");
        // The main button leads and is the only one.
        assert!(
            b[0].primary && b.iter().skip(1).all(|b| !b.primary),
            "{what}"
        );
        // What comes after the fixed places is a choice-bound extra, never one of the eight.
        assert!(
            b.iter().skip(8).all(|b| !matches!(
                b.act,
                BtnAct::Connect | BtnAct::Edit | BtnAct::New | BtnAct::Import
            )),
            "{what}"
        );
    };
    for name in ["web1", "alpha", "beta", "pc1", "Ubuntu", "PowerShell"] {
        let mut v = view();
        v.click_manage(row_of(&v, &cx, name), false, false, &cx);
        check(&v, name);
    }
    // A tag row, and the last one (a file or nothing at the end).
    let mut v = view();
    let tag = rows(&v, &cx)
        .iter()
        .position(|r| r.starts_with('#'))
        .unwrap();
    v.click_manage(tag, false, false, &cx);
    check(&v, "tag");
    let b = v.buttons(&cx);
    assert_eq!(b[0].act, BtnAct::OpenAll);
    // Several.
    let mut v = view();
    v.click_manage(row_of(&v, &cx, "web1"), false, false, &cx);
    v.click_manage(row_of(&v, &cx, "pc1"), true, false, &cx);
    check(&v, "several");
    // Nothing found: everything for a choice is there and disabled, the general ones work.
    let fx = Fx::new("no such connection");
    let cx = fx.cx();
    let v = view();
    let b = v.buttons(&cx);
    let places: Vec<usize> = b.iter().map(|b| place(b.act)).collect();
    assert_eq!(places, (0..8).collect::<Vec<_>>());
    for b in &b {
        let general = matches!(
            b.act,
            BtnAct::New | BtnAct::NewRdp | BtnAct::Import | BtnAct::LinkFile
        );
        assert_eq!(b.enabled, general, "{:?}", b.act);
    }
}

#[test]
fn what_does_not_apply_is_disabled_not_removed() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = view();
    // A host of ~/.ssh/config without deviations: no delete, no copy; connecting and editing work.
    v.click_manage(row_of(&v, &cx, "alpha"), false, false, &cx);
    let b = v.buttons(&cx);
    let state = |act: BtnAct| b.iter().find(|b| b.act == act).map(|b| b.enabled);
    assert_eq!(state(BtnAct::Connect), Some(true));
    assert_eq!(state(BtnAct::Edit), Some(true));
    assert_eq!(state(BtnAct::Delete), Some(false));
    assert_eq!(state(BtnAct::CopyToFile), Some(false));
    // An own connection: all of them work.
    let mut v = view();
    v.click_manage(row_of(&v, &cx, "web1"), false, false, &cx);
    let b = v.buttons(&cx);
    let state = |act: BtnAct| b.iter().find(|b| b.act == act).map(|b| b.enabled);
    assert_eq!(state(BtnAct::Delete), Some(true));
    assert_eq!(state(BtnAct::CopyToFile), Some(true));
}
