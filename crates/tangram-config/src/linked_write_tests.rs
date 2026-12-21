use super::*;
use crate::paths::testutil::TempDir;
use std::path::PathBuf;

const TEAM: &str = "\
# Ops team connections
[[ssh]]
name = \"web\"   # the web server
host = \"web.example\"
user = \"ops\"
future_field = \"kept\"

# the database
[[ssh]]
name = \"db\"
host = \"db.example\"

[[rdp]]
name = \"desk\"
host = \"desk.example\"
";

fn team_file(tag: &str, text: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(tag);
    let path = dir.0.join("team.toml");
    std::fs::write(&path, text).unwrap();
    (dir, path)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn ssh(path: &Path, name: &str) -> OwnSsh {
    parse_team_file(&read(path))
        .unwrap()
        .find_ssh(name)
        .cloned()
        .unwrap()
}

#[test]
fn a_change_touches_only_its_entry_and_keeps_comments_order_and_unknown_fields() {
    let (_d, path) = team_file("tw-change", TEAM);
    let base = ssh(&path, "web");
    let entry = OwnSsh {
        port: Some(2222),
        ..base.clone()
    };
    let r = write_team_file(
        &path,
        &[TeamChange::Change {
            base: TeamEntry::Ssh(base),
            entry: TeamEntry::Ssh(entry),
        }],
    )
    .unwrap();
    assert_eq!(r.done, vec![(TeamKind::Ssh, "web".to_owned())]);
    assert!(r.refused.is_empty());
    let text = read(&path);
    assert!(text.starts_with("# Ops team connections\n"));
    assert!(text.contains("# the web server"));
    assert!(text.contains("future_field = \"kept\""));
    assert!(text.contains("# the database"));
    assert!(text.contains("port = 2222"));
    // The other entries are left exactly as they were, in their order.
    let web = text.find("\"web\"").unwrap();
    let db = text.find("\"db\"").unwrap();
    let desk = text.find("\"desk\"").unwrap();
    assert!(web < db && db < desk);
    assert!(text.contains("[[ssh]]\nname = \"db\"\nhost = \"db.example\"\n"));
    // No temporary file is left behind.
    let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
    assert_eq!(left.len(), 1);
}

#[test]
fn a_colleagues_change_is_never_overwritten() {
    let (_d, path) = team_file("tw-conflict", TEAM);
    let base = ssh(&path, "web");
    // A colleague changes the host after the form was opened.
    std::fs::write(&path, TEAM.replace("web.example", "web2.example")).unwrap();
    let before = read(&path);
    let r = write_team_file(
        &path,
        &[TeamChange::Change {
            base: TeamEntry::Ssh(base.clone()),
            entry: TeamEntry::Ssh(OwnSsh {
                user: Some("me".into()),
                ..base.clone()
            }),
        }],
    )
    .unwrap();
    assert!(r.done.is_empty());
    let [TeamRefusal::Changed { now: Some(now), .. }] = r.refused.as_slice() else {
        panic!("{r:?}");
    };
    assert_eq!(now.target_text(), "ops@web2.example");
    assert_eq!(read(&path), before, "nothing written");
    // Deleting it is refused just the same; deleting one that is gone already is reported.
    let r = write_team_file(&path, &[TeamChange::Remove(TeamEntry::Ssh(base))]).unwrap();
    assert!(r.done.is_empty() && r.refused.len() == 1);
    let gone = OwnSsh {
        name: "old".into(),
        ..OwnSsh::default()
    };
    let r = write_team_file(&path, &[TeamChange::Remove(TeamEntry::Ssh(gone))]).unwrap();
    assert!(matches!(
        r.refused.as_slice(),
        [TeamRefusal::Changed { now: None, .. }]
    ));
    assert_eq!(read(&path), before);
}

#[test]
fn changes_of_other_entries_by_colleagues_stay() {
    let (_d, path) = team_file("tw-other", TEAM);
    let base = ssh(&path, "web");
    // A colleague changed "db" and added "cache" meanwhile: the change of "web" still goes in, theirs stays.
    let theirs = format!(
        "{}\n[[ssh]]\nname = \"cache\"\nhost = \"cache.example\"\n",
        TEAM.replace("db.example", "db2.example")
    );
    std::fs::write(&path, &theirs).unwrap();
    let r = write_team_file(
        &path,
        &[TeamChange::Change {
            base: TeamEntry::Ssh(base.clone()),
            entry: TeamEntry::Ssh(OwnSsh {
                port: Some(2200),
                ..base
            }),
        }],
    )
    .unwrap();
    assert_eq!(r.done.len(), 1);
    let text = read(&path);
    assert!(text.contains("db2.example") && text.contains("cache.example"));
    assert!(text.contains("port = 2200"));
}

#[test]
fn no_stored_password_goes_into_the_file() {
    let (_d, path) = team_file(
        "tw-secret",
        &format!("{TEAM}\n[[ssh]]\nname = \"legacy\"\npassword_secret = \"by-hand\"\n"),
    );
    let new = OwnSsh {
        name: "new".into(),
        host: Some("new.example".into()),
        password_secret: Some("mine".into()),
        passphrase_secret: Some("key".into()),
        ..OwnSsh::default()
    };
    let rdp = OwnRdp {
        name: "win".into(),
        host: Some("win.example".into()),
        password_secret: Some("mine".into()),
        ..OwnRdp::default()
    };
    let base = ssh(&path, "web");
    let r = write_team_file(
        &path,
        &[
            TeamChange::Add(TeamEntry::Ssh(new)),
            TeamChange::Add(TeamEntry::Rdp(rdp.clone())),
            TeamChange::Change {
                base: TeamEntry::Ssh(base.clone()),
                entry: TeamEntry::Ssh(OwnSsh {
                    password_secret: Some("mine".into()),
                    ..base
                }),
            },
            TeamChange::Put(TeamEntry::Rdp(OwnRdp {
                name: "desk".into(),
                ..rdp
            })),
        ],
    )
    .unwrap();
    assert_eq!(r.done.len(), 4, "{r:?}");
    let text = read(&path);
    assert!(
        !text.contains("mine") && !text.contains("\"key\""),
        "{text}"
    );
    // A key someone wrote by hand is not touched (it is never read either).
    assert!(text.contains("by-hand"));
    let parsed = parse_team_file(&text).unwrap();
    assert!(parsed.find_ssh("new").is_some() && parsed.find_rdp("win").is_some());
    // A new file holds no stored password either.
    let fresh = path.with_file_name("fresh.toml");
    create_team_file(
        &fresh,
        &[TeamEntry::Ssh(OwnSsh {
            name: "x".into(),
            password_secret: Some("mine".into()),
            ..OwnSsh::default()
        })],
    )
    .unwrap();
    assert!(!read(&fresh).contains("mine"));
}

#[test]
fn copies_leave_out_the_programs_answers_and_what_is_deselected() {
    let own = OwnSsh {
        name: "a".into(),
        host: Some("a.example".into()),
        user: Some("me".into()),
        identity_file: Some("~/.ssh/id_mine".into()),
        helper: Some(true),
        helper_update: Some(crate::HelperUpdate::Ask),
        durable: Some(true),
        durable_orphan: Some(crate::DurableOrphan::Day),
        password_secret: Some("pw".into()),
        tags: vec!["prod".into()],
        ..OwnSsh::default()
    };
    let c = team_copy_of_ssh(&own, false, false);
    assert_eq!(
        c,
        OwnSsh {
            name: "a".into(),
            host: Some("a.example".into()),
            tags: vec!["prod".into()],
            ..OwnSsh::default()
        }
    );
    let c = team_copy_of_ssh(&own, true, true);
    assert_eq!(c.user.as_deref(), Some("me"));
    assert_eq!(c.identity_file.as_deref(), Some("~/.ssh/id_mine"));
    assert_eq!(c.password_secret, None);
    let r = team_copy_of_rdp(
        &OwnRdp {
            name: "w".into(),
            user: Some("me".into()),
            password_secret: Some("pw".into()),
            ..OwnRdp::default()
        },
        false,
    );
    assert_eq!((r.user, r.password_secret), (None, None));
}

#[test]
fn names_are_not_taken_twice_and_put_replaces() {
    let (_d, path) = team_file("tw-names", TEAM);
    let web = OwnSsh {
        name: "WEB".into(),
        host: Some("other".into()),
        ..OwnSsh::default()
    };
    let r = write_team_file(&path, &[TeamChange::Add(TeamEntry::Ssh(web.clone()))]).unwrap();
    assert!(matches!(
        r.refused.as_slice(),
        [TeamRefusal::NameTaken { .. }]
    ));
    // The RDP list is its own: an RDP connection "web" is fine.
    let r = write_team_file(
        &path,
        &[TeamChange::Add(TeamEntry::Rdp(OwnRdp {
            name: "web".into(),
            ..OwnRdp::default()
        }))],
    )
    .unwrap();
    assert_eq!(r.done.len(), 1);
    // Renaming onto a taken name is refused.
    let base = ssh(&path, "db");
    let r = write_team_file(
        &path,
        &[TeamChange::Change {
            base: TeamEntry::Ssh(base.clone()),
            entry: TeamEntry::Ssh(OwnSsh {
                name: "web".into(),
                ..base
            }),
        }],
    )
    .unwrap();
    assert!(matches!(
        r.refused.as_slice(),
        [TeamRefusal::NameTaken { .. }]
    ));
    // "Ersetzen" replaces the whole entry in its place (its old fields go).
    write_team_file(&path, &[TeamChange::Put(TeamEntry::Ssh(web))]).unwrap();
    let text = read(&path);
    assert!(!text.contains("future_field") && text.contains("host = \"other\""));
    assert!(text.find("\"WEB\"").unwrap() < text.find("\"db\"").unwrap());
}

#[test]
fn delete_removes_only_that_entry() {
    let (_d, path) = team_file("tw-delete", TEAM);
    let base = ssh(&path, "db");
    let r = write_team_file(&path, &[TeamChange::Remove(TeamEntry::Ssh(base))]).unwrap();
    assert_eq!(r.done.len(), 1);
    let text = read(&path);
    assert!(!text.contains("db.example"));
    assert!(text.contains("future_field") && text.contains("desk.example"));
}

#[test]
fn the_head_comment_of_the_file_stays_when_the_first_entry_goes() {
    let (_d, path) = team_file("tw-head", TEAM);
    let web = TeamEntry::Ssh(ssh(&path, "web"));
    write_team_file(&path, &[TeamChange::Remove(web)]).unwrap();
    let text = read(&path);
    assert!(text.starts_with("# Ops team connections\n"), "{text}");
    // The comment of the next entry stays with it.
    assert!(text.contains("# the database\n[[ssh]]"), "{text}");
    assert!(parse_team_file(&text).unwrap().find_ssh("db").is_some());
    // Deleting all keeps it too.
    let db = TeamEntry::Ssh(ssh(&path, "db"));
    let desk = parse_team_file(&read(&path)).unwrap().rdp[0].clone();
    write_team_file(
        &path,
        &[
            TeamChange::Remove(db),
            TeamChange::Remove(TeamEntry::Rdp(desk)),
        ],
    )
    .unwrap();
    let text = read(&path);
    assert!(text.contains("# Ops team connections"), "{text}");
    assert!(!text.contains("[["), "{text}");
}

#[test]
fn a_write_protected_or_broken_file_is_not_changed() {
    let (_d, path) = team_file("tw-ro", TEAM);
    let base = ssh(&path, "db");
    let mut perm = std::fs::metadata(&path).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&path, perm.clone()).unwrap();
    let r = write_team_file(&path, &[TeamChange::Remove(TeamEntry::Ssh(base.clone()))]);
    assert_eq!(r, Err(TeamWriteError::ReadOnly));
    assert_eq!(read(&path), TEAM);
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&path, perm).unwrap();

    std::fs::write(&path, "[[ssh]\nname = ").unwrap();
    let r = write_team_file(&path, &[TeamChange::Remove(TeamEntry::Ssh(base.clone()))]);
    assert!(matches!(r, Err(TeamWriteError::Syntax(_))));
    std::fs::write(&path, "ssh = 3\n").unwrap();
    let r = write_team_file(&path, &[TeamChange::Remove(TeamEntry::Ssh(base))]);
    assert_eq!(r, Err(TeamWriteError::UnusualForm(TeamKind::Ssh)));
    let missing = path.with_file_name("gone.toml");
    let r = write_team_file(&missing, &[]);
    assert_eq!(r, Err(TeamWriteError::Missing));
}

#[test]
fn a_new_file_is_never_put_over_an_existing_one() {
    let (_d, path) = team_file("tw-create", TEAM);
    let e = TeamEntry::Ssh(OwnSsh {
        name: "a".into(),
        host: Some("a.example".into()),
        ..OwnSsh::default()
    });
    assert_eq!(
        create_team_file(&path, std::slice::from_ref(&e)),
        Err(TeamWriteError::Exists)
    );
    assert_eq!(read(&path), TEAM);
    let fresh = path.with_file_name("new.toml");
    create_team_file(&fresh, &[e.clone(), e]).unwrap();
    let parsed = parse_team_file(&read(&fresh)).unwrap();
    assert_eq!(parsed.ssh.len(), 1);
    assert!(parsed.issues.is_empty());
    assert!(read(&fresh).starts_with('#'));
}

#[test]
fn a_bom_and_crlf_stay() {
    let (_d, path) = team_file("tw-bom", &format!("\u{feff}{}", TEAM.replace('\n', "\r\n")));
    let base = ssh(&path, "db");
    write_team_file(
        &path,
        &[TeamChange::Change {
            base: TeamEntry::Ssh(base.clone()),
            entry: TeamEntry::Ssh(OwnSsh {
                port: Some(5),
                ..base
            }),
        }],
    )
    .unwrap();
    let text = read(&path);
    assert!(text.starts_with('\u{feff}'));
    assert!(!text.replace("\r\n", "").contains('\n'));
}

/// A first table of that name that the reader skips (broken) must never let the second one be changed or
/// deleted through the first one: both name the same connection, so it is refused.
#[test]
fn a_name_used_by_two_tables_is_never_changed_or_deleted() {
    let text = "[[ssh]]\nname = \"web\"\nport = \"not a number\"\n\n[[ssh]]\nname = \"web\"\nhost = \"web.example\"\n";
    let (_d, path) = team_file("tw-twice", text);
    let base = ssh(&path, "web");
    assert_eq!(base.host.as_deref(), Some("web.example"));
    let entry = OwnSsh {
        port: Some(2222),
        ..base.clone()
    };
    let r = write_team_file(
        &path,
        &[
            TeamChange::Change {
                base: TeamEntry::Ssh(base.clone()),
                entry: TeamEntry::Ssh(entry.clone()),
            },
            TeamChange::Remove(TeamEntry::Ssh(base.clone())),
            TeamChange::Put(TeamEntry::Ssh(entry)),
        ],
    )
    .unwrap();
    assert!(r.done.is_empty());
    assert_eq!(r.refused.len(), 3);
    assert!(
        r.refused
            .iter()
            .all(|x| matches!(x, TeamRefusal::Ambiguous { name, .. } if name == "web"))
    );
    assert_eq!(read(&path), text);
}

#[test]
fn a_symbolic_link_stays_a_link_and_its_target_is_written() {
    let (d, target) = team_file("tw-link", TEAM);
    let link = d.0.join("link.toml");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&target, &link);
    if made.is_err() {
        // Windows without the right to make symbolic links (no developer mode): nothing to check here.
        return;
    }
    let base = ssh(&link, "db");
    let entry = OwnSsh {
        port: Some(2200),
        ..base.clone()
    };
    write_team_file(
        &link,
        &[TeamChange::Change {
            base: TeamEntry::Ssh(base),
            entry: TeamEntry::Ssh(entry),
        }],
    )
    .unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(read(&target).contains("port = 2200"));
}

fn change_db(path: &Path) -> Result<TeamWriteReport, TeamWriteError> {
    let base = ssh(path, "db");
    let entry = OwnSsh {
        port: Some(2201),
        ..base.clone()
    };
    write_team_file(
        path,
        &[TeamChange::Change {
            base: TeamEntry::Ssh(base),
            entry: TeamEntry::Ssh(entry),
        }],
    )
}

#[cfg(unix)]
#[test]
fn the_file_keeps_its_group_and_mode() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let (_d, path) = team_file("tw-mode", TEAM);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
    let before = std::fs::metadata(&path).unwrap();
    change_db(&path).unwrap();
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(after.mode() & 0o7777, 0o664);
    assert_eq!(after.gid(), before.gid());
    assert!(read(&path).contains("port = 2201"));
}

#[cfg(windows)]
#[test]
fn the_file_keeps_its_attributes_and_access_rights() {
    use std::os::windows::fs::MetadataExt as _;
    const HIDDEN: u32 = 0x2;
    let (_d, path) = team_file("tw-acl", TEAM);
    // An explicit entry in the access list (the local group "Users" may read) and the hidden attribute: a file
    // renamed over it would get the folder's rights and no attribute.
    let granted = std::process::Command::new("icacls")
        .arg(&path)
        .args(["/grant", "*S-1-5-32-545:(R)"])
        .output()
        .is_ok_and(|o| o.status.success());
    let hidden = std::process::Command::new("attrib")
        .arg("+h")
        .arg(&path)
        .status()
        .is_ok_and(|s| s.success());
    assert!(hidden);
    let acl = |p: &Path| {
        std::process::Command::new("icacls")
            .arg(p)
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    let before = acl(&path);
    change_db(&path).unwrap();
    assert!(read(&path).contains("port = 2201"));
    let attrs = std::fs::metadata(&path).unwrap().file_attributes();
    assert_ne!(attrs & HIDDEN, 0, "hidden attribute lost");
    if granted {
        assert_eq!(acl(&path), before);
    }
}
