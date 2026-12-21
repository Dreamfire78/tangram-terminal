use std::sync::Arc;

use super::*;
use crate::linked_team::{TeamIssue, TeamKind, parse_team_file};
use crate::paths::testutil::TempDir;
use crate::resolve::{ConnectionKind, ConnectionSource, Connections, ResolveError};
use crate::ssh_config::SshLocations;

// ----- ids ---------------------------------------------------------------------------------------

#[test]
fn ids_name_file_and_connection() {
    let id = linked_id("abc12345", "web/prod");
    assert_eq!(id, "team:abc12345/web/prod");
    assert_eq!(split_linked_id(&id), Some(("abc12345", "web/prod")));
    assert_eq!(
        split_linked_id("TEAM:abc12345/web"),
        Some(("abc12345", "web"))
    );
    assert!(is_linked_id(&id));
    assert_eq!(linked_display_name(&id), "web/prod");
    assert_eq!(linked_display_name("web"), "web");
    for not in [
        "web",
        "team:",
        "team:abc",
        "team:/web",
        "team:abc/",
        "team:a b/web",
        "putty:web",
    ] {
        assert!(!is_linked_id(not), "{not}");
    }
}

#[test]
fn new_file_ids_differ_and_avoid_taken_ones() {
    let a = new_file_id(&[]);
    let b = new_file_id(&[a.as_str()]);
    assert_ne!(a, b);
    assert_eq!(a.len(), FILE_ID_LEN);
    assert!(valid_file_id(&a) && a.starts_with(|c: char| c.is_ascii_lowercase()));
}

// ----- paths -------------------------------------------------------------------------------------

fn env(k: &str) -> Option<String> {
    match k {
        "SHARE" => Some(r"\\fs01\ops".into()),
        "USERPROFILE" | "HOME" => Some(r"C:\Users\alice".into()),
        "TEAM" => Some("/srv/team".into()),
        _ => None,
    }
}

#[test]
fn windows_paths_expand_variables_home_unc_and_relative() {
    let cfg = Path::new(r"D:\Tangram\config");
    let home = Path::new(r"C:\Users\alice");
    let r = |p: &str| resolve_with(p, cfg, Some(home), true, &env);
    assert_eq!(
        r(r"%SHARE%\team.toml"),
        PathBuf::from(r"\\fs01\ops\team.toml")
    );
    assert_eq!(
        r(r"\\fs01\c$\team.toml"),
        PathBuf::from(r"\\fs01\c$\team.toml")
    );
    assert_eq!(r(r"~\OneDrive\team.toml"), home.join(r"OneDrive\team.toml"));
    assert_eq!(r(r"team\ops.toml"), cfg.join(r"team\ops.toml"));
    assert_eq!(
        r(r"C:\x\%NOPE%\t.toml"),
        PathBuf::from(r"C:\x\%NOPE%\t.toml")
    );
    assert_eq!(r("100% sure.toml"), cfg.join("100% sure.toml"));
}

#[test]
fn unix_paths_expand_dollar_variables() {
    let cfg = Path::new("/home/a/.config/tangram");
    let home = Path::new("/home/a");
    let r = |p: &str| resolve_with(p, cfg, Some(home), false, &env);
    assert_eq!(r("$TEAM/ops.toml"), PathBuf::from("/srv/team/ops.toml"));
    assert_eq!(r("${TEAM}/ops.toml"), PathBuf::from("/srv/team/ops.toml"));
    assert_eq!(r("~/team.toml"), home.join("team.toml"));
    assert_eq!(r("$NOPE/x.toml"), cfg.join("$NOPE/x.toml"));
    assert_eq!(r("team.toml"), cfg.join("team.toml"));
}

// ----- connection-files.toml ---------------------------------------------------------------------

fn paths(tag: &str) -> (TempDir, Paths) {
    let dir = TempDir::new(tag);
    let paths = Paths::in_home(dir.0.join("app"));
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    (dir, paths)
}

#[test]
fn the_list_is_read_leniently() {
    let src = r#"
future = 1
[[file]]
id = "Ops1"
name = "Ops"
path = '\\fs01\ops\team.toml'
colour = "red"
[[file]]
name = "No id"
path = "x.toml"
[[file]]
id = "ops1"
name = "Twice"
path = "y.toml"
[[file]]
id = "dev"
name = "Dev"
path = "dev.toml"
allow_changes = true
[[password_target]]
kind = "ssh"
connection = "team:ops1/web"
target = "ops@web:22"
[[password_target]]
kind = "ssh"
connection = "team:ops1/half"
[[password_target]]
connection = "team:ops1/nokind"
target = "ops@old:22"
"#;
    let (l, warnings) = LinkedFiles::parse(src, Path::new("connection-files.toml")).unwrap();
    assert_eq!(l.files.len(), 2);
    assert_eq!(l.files[0].id, "ops1");
    assert!(!l.files[0].allow_changes && l.files[1].allow_changes);
    assert_eq!(warnings.len(), 2);
    assert_eq!(
        l.binding(TeamKind::Ssh, "TEAM:ops1/WEB"),
        Some("ops@web:22")
    );
    assert_eq!(l.binding(TeamKind::Rdp, "team:ops1/web"), None);
    assert_eq!(l.binding(TeamKind::Ssh, "team:ops1/half"), None);
    // A binding without a kind binds nothing: the password is asked for.
    assert_eq!(l.binding(TeamKind::Ssh, "team:ops1/nokind"), None);
    assert_eq!(l.binding(TeamKind::Rdp, "team:ops1/nokind"), None);
    assert!(LinkedFiles::parse("[[file]\n", Path::new("x")).is_err());
}

#[test]
fn linking_renaming_moving_and_unlinking_keep_comments_and_ids() {
    let (_d, p) = paths("linked-edit");
    let a = add_linked_file(&p, " Ops ", r"\\fs01\ops\team.toml", false).unwrap();
    let b = add_linked_file(&p, "Dev", "dev.toml", true).unwrap();
    assert_ne!(a.id, b.id);
    assert_eq!(a.name, "Ops");
    let file = p.linked_files_file();
    // A comment of the user stays through every change.
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}\n# my note\n")).unwrap();
    rename_linked_file(&p, &a.id, "Operations").unwrap();
    set_linked_file_path(&p, &b.id, "~/dev.toml").unwrap();
    set_linked_file_allow_changes(&p, &a.id, true).unwrap();
    move_linked_file(&p, &b.id, 0).unwrap();
    let (l, w) = LinkedFiles::load(&p).unwrap();
    assert!(w.is_empty());
    let ids: Vec<&str> = l.files.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, [b.id.as_str(), a.id.as_str()]);
    assert_eq!(l.files[1].name, "Operations");
    assert!(l.files[1].allow_changes);
    assert_eq!(l.files[0].path, "~/dev.toml");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("# my note")
    );
    // Folding the block is remembered (only `folded = true` is written).
    assert!(!l.files[0].folded);
    set_linked_file_folded(&p, &a.id, true).unwrap();
    let (l2, _) = LinkedFiles::load(&p).unwrap();
    assert!(l2.files[1].folded && !l2.files[0].folded);
    set_linked_file_folded(&p, &a.id, false).unwrap();
    assert!(!std::fs::read_to_string(&file).unwrap().contains("folded"));
    assert!(rename_linked_file(&p, "nope", "x").is_err());
    assert!(remove_linked_file(&p, &b.id).unwrap());
    assert!(!remove_linked_file(&p, &b.id).unwrap());
    let (l, _) = LinkedFiles::load(&p).unwrap();
    assert_eq!(l.files.len(), 1);
    assert_eq!(l.files[0].id, a.id);
}

#[test]
fn password_bindings_are_set_changed_and_removed() {
    let (_d, p) = paths("linked-bind");
    let ssh = TeamKind::Ssh;
    let rdp = TeamKind::Rdp;
    bind_password(&p, ssh, "team:ops1/web", Some("ops@web:22")).unwrap();
    bind_password(&p, ssh, "team:ops1/db", Some("pg@db:5432")).unwrap();
    // An RDP connection of the same name is bound on its own.
    bind_password(&p, rdp, "team:ops1/web", Some("CORP\\ops@web:3389")).unwrap();
    bind_password(&p, ssh, "team:ops1/web", Some("ops@web2:22")).unwrap();
    bind_password(&p, ssh, "team:ops1/db", None).unwrap();
    let (l, _) = LinkedFiles::load(&p).unwrap();
    assert_eq!(l.bindings.len(), 2);
    assert_eq!(l.binding(ssh, "team:ops1/web"), Some("ops@web2:22"));
    assert_eq!(l.binding(rdp, "team:ops1/web"), Some("CORP\\ops@web:3389"));
    bind_password(&p, rdp, "team:ops1/web", None).unwrap();
    let (l, _) = LinkedFiles::load(&p).unwrap();
    assert_eq!(l.binding(ssh, "team:ops1/web"), Some("ops@web2:22"));
    assert_eq!(l.binding(rdp, "team:ops1/web"), None);
}

// ----- the content of a linked file ---------------------------------------------------------------

#[test]
fn a_linked_file_skips_what_it_cannot_use_and_never_takes_passwords() {
    let src = r#"
[[ssh]]
name = "web"
host = "web.example.test"
user = "ops"
password_secret = "team-web"
passphrase_secret = "team-key"
future_field = "x"
[[ssh]]
name = "broken"
port = "not a number"
[[ssh]]
host = "nameless.example.test"
[[ssh]]
name = "WEB"
host = "other.example.test"
[[rdp]]
name = "desk"
host = "desk.example.test"
password_secret = "desk"
[[rdp]]
name = "kbd"
keyboard_layout = "xx-nope"
[[wsl]]
name = "Ubuntu"
[later]
x = 1
"#;
    let f = parse_team_file(src).unwrap();
    assert_eq!(f.ssh.len(), 1);
    assert_eq!(f.ssh[0].host.as_deref(), Some("web.example.test"));
    assert!(f.ssh[0].password_secret.is_none() && f.ssh[0].passphrase_secret.is_none());
    assert_eq!(f.rdp.len(), 1);
    assert!(f.rdp[0].password_secret.is_none());
    let count = |p: fn(&TeamIssue) -> bool| f.issues.iter().filter(|i| p(i)).count();
    assert_eq!(count(|i| matches!(i, TeamIssue::SecretIgnored { .. })), 2);
    assert_eq!(
        count(|i| matches!(i, TeamIssue::UnknownField { field, .. } if field == "future_field")),
        1
    );
    assert_eq!(count(|i| matches!(i, TeamIssue::BadEntry { .. })), 2);
    assert_eq!(count(|i| matches!(i, TeamIssue::NoName { .. })), 1);
    assert_eq!(count(|i| matches!(i, TeamIssue::Duplicate { .. })), 1);
    // Left out: 2 bad values, 1 without name, 1 duplicate. Unknown field, ignored secrets and section are notes.
    assert_eq!(f.skipped(), 4);
    assert_eq!(
        count(|i| matches!(i, TeamIssue::UnknownSection(s) if s == "later")),
        1
    );
    // Every issue has a text in both languages.
    for i in &f.issues {
        assert!(!i.text().resolve_in(tangram_i18n::Lang::De).is_empty());
    }
    // A syntax error rejects the file as a whole, with its place.
    let e = parse_team_file("[[ssh]]\nname = \"a\nhost = 1\n").unwrap_err();
    assert_eq!(e.line, Some(2));
    // An own connections.toml is a linked file as it is.
    let own = crate::own::example_connections_file();
    assert!(parse_team_file(&own).is_ok());
}

// ----- connections of linked files ---------------------------------------------------------------

struct Env {
    _dir: TempDir,
    paths: Paths,
    loc: SshLocations,
}

fn setup(tag: &str, ssh: &str, own: &str) -> Env {
    let (dir, paths) = paths(tag);
    let home = dir.0.join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh").join("config"), ssh).unwrap();
    std::fs::write(paths.connections_file(), own).unwrap();
    let loc = SshLocations::with_home(&home);
    Env {
        _dir: dir,
        paths,
        loc,
    }
}

const OPS: &str = r#"
[[ssh]]
name = "web"
host = "web.ops.test"
user = "ops"
proxy_jump = "bastion"
shell = "tmux attach"
[[ssh]]
name = "bastion"
host = "bastion.ops.test"
[[rdp]]
name = "desk"
host = "desk.ops.test"
user = "ops"
domain = "CORP"
"#;

const DEV: &str = r#"
[[ssh]]
name = "web"
host = "web.dev.test"
[[ssh]]
name = "db"
host = "db.dev.test"
proxy_jump = "bastion"
"#;

impl Env {
    fn link(&self, name: &str) -> LinkedFile {
        add_linked_file(&self.paths, name, &format!("{name}.toml"), false).unwrap()
    }

    fn conns(&self, data: &[(&LinkedFile, &str)]) -> Connections {
        let mut c = Connections::load(&self.paths, &self.loc);
        c.set_linked_data(
            data.iter()
                .map(|(f, src)| (f.id.clone(), Arc::new(parse_team_file(src).unwrap())))
                .collect(),
        );
        c
    }
}

#[test]
fn same_names_in_several_files_and_the_own_list_stand_side_by_side() {
    let e = setup(
        "linked-names",
        "Host bastion\n  HostName bastion.mine.test\n",
        "[[ssh]]\nname = \"web\"\nhost = \"web.mine.test\"\n",
    );
    let (ops, dev) = (e.link("Ops"), e.link("Dev"));
    let c = e.conns(&[(&ops, OPS), (&dev, DEV)]);
    let entries = c.entries();
    let webs: Vec<_> = entries.iter().filter(|x| x.name == "web").collect();
    assert_eq!(webs.len(), 3);
    assert_eq!(webs[0].source, ConnectionSource::Own);
    assert_eq!(webs[1].file.as_ref().map(|f| f.name.as_str()), Some("Ops"));
    assert_eq!(webs[2].file.as_ref().map(|f| f.name.as_str()), Some("Dev"));
    // The typed name is the own connection, never the one of a file.
    assert_eq!(c.resolve_ssh("web").unwrap().hostname, "web.mine.test");
    assert_eq!(c.resolve_ssh(&webs[1].id).unwrap().hostname, "web.ops.test");
    assert_eq!(c.resolve_ssh(&webs[2].id).unwrap().hostname, "web.dev.test");
    assert_eq!(
        c.resolve_ssh(&webs[1].id).unwrap().source,
        ConnectionSource::Linked
    );
    assert_eq!(
        c.resolve_ssh("bastion").unwrap().hostname,
        "bastion.mine.test"
    );
    // RDP of the file: listed by name, found by id.
    let desk = entries
        .iter()
        .find(|x| x.kind == ConnectionKind::Rdp)
        .unwrap();
    assert_eq!(desk.name, "desk");
    assert_eq!(
        c.find_rdp(&desk.id).unwrap().host.as_deref(),
        Some("desk.ops.test")
    );
    assert!(c.has_rdp() && c.rdp().len() == 1);
    // A connection the file does not have (any more).
    assert!(matches!(
        c.resolve_ssh(&linked_id(&ops.id, "gone")),
        Err(ResolveError::UnknownLinked(_))
    ));
}

#[test]
fn a_jump_host_is_looked_for_in_the_same_file_first() {
    let e = setup(
        "linked-jump",
        "Host bastion\n  HostName bastion.mine.test\n",
        "",
    );
    let (ops, dev) = (e.link("Ops"), e.link("Dev"));
    let c = e.conns(&[(&ops, OPS), (&dev, DEV)]);
    let web = c.resolve_ssh(&linked_id(&ops.id, "web")).unwrap();
    assert_eq!(web.proxy_jump[0].hostname, "bastion.ops.test");
    // Dev has no bastion: as before (here ~/.ssh/config).
    let db = c.resolve_ssh(&linked_id(&dev.id, "db")).unwrap();
    assert_eq!(db.proxy_jump[0].hostname, "bastion.mine.test");
}

#[test]
fn overrides_apply_for_ssh_and_rdp_and_orphans_do_no_harm() {
    let e = setup("linked-over", "", "");
    let ops = e.link("Ops");
    let web = linked_id(&ops.id, "web");
    let desk = linked_id(&ops.id, "desk");
    let own = format!(
        "[[ssh]]\nname = \"{web}\"\nuser = \"alice\"\ntags = [\"mine\"]\nhelper = true\n\
         [[ssh]]\nname = \"{}\"\nuser = \"x\"\n\
         [[rdp]]\nname = \"{desk}\"\nuser = \"alice\"\nclipboard = false\n",
        linked_id(&ops.id, "gone")
    );
    std::fs::write(e.paths.connections_file(), own).unwrap();
    let c = e.conns(&[(&ops, OPS)]);
    let h = c.resolve_ssh(&web).unwrap();
    assert_eq!(
        (h.user.as_str(), h.hostname.as_str()),
        ("alice", "web.ops.test")
    );
    assert_eq!(h.app.shell.as_deref(), Some("tmux attach"));
    assert_eq!(h.app.helper, Some(true));
    let r = c.find_rdp(&desk).unwrap();
    assert_eq!(r.user.as_deref(), Some("alice"));
    assert_eq!(r.domain.as_deref(), Some("CORP"));
    assert_eq!(r.clipboard, Some(false));
    let entries = c.entries();
    assert_eq!(entries.iter().find(|x| x.id == web).unwrap().tags, ["mine"]);
    // Overrides (also orphaned ones) are no connections of their own.
    assert_eq!(entries.len(), 3, "{entries:?}");
    assert!(entries.iter().all(|x| x.source == ConnectionSource::Linked));
    assert!(c.existing_targets().is_empty());
    assert!(c.own_rdp().next().is_none());
    // The program's answers go to connections.toml under the id, never into the file.
    crate::own::set_ssh_durable(&e.paths, &linked_id(&ops.id, "bastion"), Some(true)).unwrap();
    let c = e.conns(&[(&ops, OPS)]);
    let b = c.resolve_ssh(&linked_id(&ops.id, "bastion")).unwrap();
    assert_eq!(
        (b.app.durable, b.hostname.as_str()),
        (Some(true), "bastion.ops.test")
    );
    assert_eq!(c.entries().len(), 3);
}

#[test]
fn renaming_the_file_keeps_the_ids() {
    let e = setup("linked-rename", "", "");
    let ops = e.link("Ops");
    let before: Vec<String> = e
        .conns(&[(&ops, OPS)])
        .entries()
        .into_iter()
        .map(|x| x.id)
        .collect();
    rename_linked_file(&e.paths, &ops.id, "Operations").unwrap();
    let c = e.conns(&[(&ops, OPS)]);
    let after: Vec<String> = c.entries().into_iter().map(|x| x.id).collect();
    assert_eq!(before, after);
    assert_eq!(c.entries()[0].file.as_ref().unwrap().name, "Operations");
}

#[test]
fn a_stored_password_does_not_follow_a_changed_target() {
    let e = setup("linked-bind-ssh", "", "");
    let ops = e.link("Ops");
    let web = linked_id(&ops.id, "web");
    let desk = linked_id(&ops.id, "desk");
    std::fs::write(
        e.paths.connections_file(),
        format!(
            "[[ssh]]\nname = \"{web}\"\npassword_secret = \"web-pw\"\npassphrase_secret = \"key\"\n\
             [[rdp]]\nname = \"{desk}\"\npassword_secret = \"desk-pw\"\n"
        ),
    )
    .unwrap();
    // Without a binding the password is not used.
    let c = e.conns(&[(&ops, OPS)]);
    let h = c.resolve_ssh(&web).unwrap();
    assert!(h.app.password_secret.is_none() && h.app.password_target_changed);
    assert_eq!(h.app.passphrase_secret.as_deref(), Some("key"));
    assert!(c.find_rdp(&desk).unwrap().password_secret.is_none());
    // Bound to the current targets: used.
    let (ssh, rdp) = (TeamKind::Ssh, TeamKind::Rdp);
    bind_password(&e.paths, ssh, &web, c.password_target(ssh, &web).as_deref()).unwrap();
    bind_password(
        &e.paths,
        rdp,
        &desk,
        c.password_target(rdp, &desk).as_deref(),
    )
    .unwrap();
    assert_eq!(
        c.password_target(ssh, &web).as_deref(),
        Some("ops@web.ops.test:22")
    );
    assert_eq!(c.password_target(rdp, &web), None);
    assert_eq!(c.password_target(ssh, &desk), None);
    assert_eq!(
        c.password_target(rdp, &desk).as_deref(),
        Some("CORP\\ops@desk.ops.test:3389")
    );
    let c = e.conns(&[(&ops, OPS)]);
    let h = c.resolve_ssh(&web).unwrap();
    assert_eq!(h.app.password_secret.as_deref(), Some("web-pw"));
    assert!(!h.app.password_target_changed);
    let remembered_before = rdp_secret_name(&c.find_rdp(&desk).unwrap());
    assert_eq!(
        c.find_rdp(&desk).unwrap().password_secret.as_deref(),
        Some("desk-pw")
    );
    // A colleague points the connections elsewhere (host, port or user): the passwords stay back.
    for changed in [
        OPS.replace("web.ops.test", "evil.test")
            .replace("desk.ops.test", "evil.test"),
        OPS.replace("user = \"ops\"", "user = \"root\""),
        OPS.replace(
            "host = \"web.ops.test\"",
            "host = \"web.ops.test\"\nport = 2222",
        )
        .replace(
            "host = \"desk.ops.test\"",
            "host = \"desk.ops.test\"\nport = 3390",
        ),
    ] {
        let c = e.conns(&[(&ops, &changed)]);
        let h = c.resolve_ssh(&web).unwrap();
        assert!(h.app.password_secret.is_none() && h.app.password_target_changed);
        let r = c.find_rdp(&desk).unwrap();
        assert!(r.password_secret.is_none());
        // The password remembered with "merken" is stored per target as well.
        assert_ne!(rdp_secret_name(&r), remembered_before);
    }
    // Own connections keep their names for remembered passwords.
    let own = crate::own::OwnRdp {
        name: "pc".into(),
        ..Default::default()
    };
    assert_eq!(rdp_secret_name(&own), "pc");
}

#[test]
fn ssh_and_rdp_connections_of_the_same_name_keep_their_passwords_apart() {
    let e = setup("linked-bind-same", "", "");
    let ops = e.link("Ops");
    let both = r#"
[[ssh]]
name = "srv"
host = "srv.ops.test"
user = "ops"
[[rdp]]
name = "srv"
host = "srv.ops.test"
user = "ops"
domain = "CORP"
"#;
    let id = linked_id(&ops.id, "srv");
    std::fs::write(
        e.paths.connections_file(),
        format!(
            "[[ssh]]\nname = \"{id}\"\npassword_secret = \"ssh-pw\"\n\
             [[rdp]]\nname = \"{id}\"\npassword_secret = \"rdp-pw\"\n"
        ),
    )
    .unwrap();
    let (ssh, rdp) = (TeamKind::Ssh, TeamKind::Rdp);
    let c = e.conns(&[(&ops, both)]);
    // Each kind has its own current target.
    assert_eq!(
        c.password_target(ssh, &id).as_deref(),
        Some("ops@srv.ops.test:22")
    );
    assert_eq!(
        c.password_target(rdp, &id).as_deref(),
        Some("CORP\\ops@srv.ops.test:3389")
    );
    // Binding the RDP password does not release the SSH one, and the other way round.
    bind_password(&e.paths, rdp, &id, c.password_target(rdp, &id).as_deref()).unwrap();
    let c = e.conns(&[(&ops, both)]);
    let h = c.resolve_ssh(&id).unwrap();
    assert!(h.app.password_secret.is_none() && h.app.password_target_changed);
    assert_eq!(
        c.find_rdp(&id).unwrap().password_secret.as_deref(),
        Some("rdp-pw")
    );
    bind_password(&e.paths, ssh, &id, c.password_target(ssh, &id).as_deref()).unwrap();
    bind_password(&e.paths, rdp, &id, None).unwrap();
    let c = e.conns(&[(&ops, both)]);
    let h = c.resolve_ssh(&id).unwrap();
    assert_eq!(h.app.password_secret.as_deref(), Some("ssh-pw"));
    assert!(c.find_rdp(&id).unwrap().password_secret.is_none());
    // Both appear in the list, each with its kind.
    let kinds: Vec<ConnectionKind> = c
        .entries()
        .into_iter()
        .filter(|x| x.id.eq_ignore_ascii_case(&id))
        .map(|x| x.kind)
        .collect();
    assert_eq!(kinds.len(), 2);
    assert!(kinds.contains(&ConnectionKind::Ssh) && kinds.contains(&ConnectionKind::Rdp));
}

#[test]
fn without_linked_files_nothing_changes() {
    let e = setup(
        "linked-none",
        "Host a\n  HostName a.test\n",
        "[[ssh]]\nname = \"b\"\n",
    );
    let c = e.conns(&[]);
    assert!(c.linked.paths().is_empty());
    assert_eq!(c.entries().len(), 2);
    assert!(c.warnings.is_empty());
}

#[test]
fn a_file_may_be_changed_only_if_allowed_and_not_write_protected() {
    let file = |id: &str, allow| LinkedFile {
        id: id.into(),
        name: id.into(),
        path: format!("{id}.toml"),
        allow_changes: allow,
        folded: false,
    };
    let files = LinkedFiles {
        files: vec![file("rw", true), file("ro", false), file("locked", true)],
        bindings: Vec::new(),
    };
    let mut c = Connections {
        linked: crate::LinkedSet::new(files, Path::new("."), None),
        ..Connections::default()
    };
    assert!(c.linked.may_change("rw") && c.linked.may_change("locked"));
    assert!(!c.linked.may_change("ro") && !c.linked.may_change("none"));
    c.set_linked_write_protected(vec!["locked".into(), "ro".into()]);
    assert!(c.linked.may_change("rw"));
    assert!(!c.linked.may_change("locked") && !c.linked.may_change("ro"));
    assert!(c.linked.is_write_protected("LOCKED"));
}

/// A key file of a linked file is marked as such (on another computer `tangram-ssh` asks before it
/// opens it); one the user's override names is his own. Nothing here touches a path.
#[test]
fn key_files_of_a_linked_file_are_marked_as_foreign() {
    use crate::resolve::{ForeignKeyFile, KeyOrigin};
    use std::path::PathBuf;
    let e = setup("linked-keys", "", "");
    let ops = e.link("Ops");
    let team = r#"
[[ssh]]
name = "unc"
host = "a.ops.test"
identity_file = '\\srv\share\k'
[[ssh]]
name = "slashes"
host = "b.ops.test"
identity_file = "//srv/share/k"
[[ssh]]
name = "long"
host = "c.ops.test"
identity_file = '\\?\UNC\srv\share\k'
[[ssh]]
name = "webdav"
host = "d.ops.test"
identity_file = '\\srv@SSL\x\k'
[[ssh]]
name = "drive"
host = "e.ops.test"
identity_file = 'Z:\keys\k'
[[ssh]]
name = "local"
host = "f.ops.test"
identity_file = 'C:\Keys\k'
[[ssh]]
name = "none"
host = "g.ops.test"
"#;
    let c = e.conns(&[(&ops, team)]);
    let id = |n: &str| crate::linked::linked_id(&ops.id, n);
    for (name, path) in [
        ("unc", r"\\srv\share\k"),
        ("slashes", "//srv/share/k"),
        ("long", r"\\?\UNC\srv\share\k"),
        ("webdav", r"\\srv@SSL\x\k"),
        ("drive", r"Z:\keys\k"),
        ("local", r"C:\Keys\k"),
    ] {
        let h = c.resolve_ssh(&id(name)).unwrap();
        assert_eq!(h.identity_files, [PathBuf::from(path)], "{name}");
        assert_eq!(
            h.foreign_identity_files,
            [ForeignKeyFile {
                path: PathBuf::from(path),
                origin: KeyOrigin::TeamFile
            }],
            "{name}"
        );
    }
    assert!(
        c.resolve_ssh(&id("none"))
            .unwrap()
            .foreign_identity_files
            .is_empty()
    );

    // An override of the user with a key file of its own: his key, no question.
    std::fs::write(
        e.paths.connections_file(),
        format!(
            "[[ssh]]\nname = \"{}\"\nidentity_file = '\\\\mine\\share\\k'\n",
            id("unc")
        ),
    )
    .unwrap();
    let c = e.conns(&[(&ops, team)]);
    let h = c.resolve_ssh(&id("unc")).unwrap();
    assert_eq!(h.identity_files, [PathBuf::from(r"\\mine\share\k")]);
    assert!(h.foreign_identity_files.is_empty());
    // An override that changes something else keeps the key file of the linked file foreign.
    std::fs::write(
        e.paths.connections_file(),
        format!("[[ssh]]\nname = \"{}\"\nuser = \"me\"\n", id("slashes")),
    )
    .unwrap();
    let c = e.conns(&[(&ops, team)]);
    let h = c.resolve_ssh(&id("slashes")).unwrap();
    assert_eq!(h.user, "me");
    assert_eq!(h.foreign_identity_files.len(), 1);
}
