use super::*;
use crate::OwnConnections;
use crate::paths::testutil::TempDir;

const FILE: &str = "# my connections\n\n[[ssh]]\n# the build box\nname = \"build\"\nhost = 'build.example.org'  # main host\nuser = \"ops\"\ngroup = \"old\"\ninit_script = \"echo hi\"\n\n[[ssh]]\nname = \"db\"\nhost = \"db.example.org\"\nport = 2222\n\n[[ssh]]\nname = \"cfg-host\"\nuser = \"me\"\n\n[[rdp]]\nname = \"pc\"\nhost = \"pc.example.org\"\nclipboard = false # keep\n\n[[wsl]]\nname = \"Ubuntu\"\ntags = [\"x\"]\n";

fn setup(tag: &str) -> (TempDir, Paths) {
    let dir = TempDir::new(tag);
    let paths = Paths::in_home(&dir.0);
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.connections_file(), FILE).unwrap();
    (dir, paths)
}

fn read(paths: &Paths) -> String {
    std::fs::read_to_string(paths.connections_file()).unwrap()
}

fn own(paths: &Paths) -> OwnConnections {
    OwnConnections::load(&paths.connections_file()).unwrap()
}

fn ssh_of(paths: &Paths, name: &str) -> OwnSsh {
    own(paths).find_ssh(name).cloned().unwrap()
}

#[test]
fn only_the_changed_keys_are_written_and_the_rest_stays() {
    let (_d, paths) = setup("batch-keys");
    let build = ssh_of(&paths, "build");
    let db = ssh_of(&paths, "db");
    let ops = vec![
        BatchOp::Ssh {
            old: Box::new(build.clone()),
            new: Box::new(OwnSsh {
                user: Some("deploy".into()),
                tags: vec!["prod".into()],
                ..build
            }),
            from_ssh_config: false,
        },
        BatchOp::Ssh {
            old: Box::new(db.clone()),
            new: Box::new(OwnSsh {
                port: None,
                tags: vec!["prod".into()],
                ..db
            }),
            from_ssh_config: false,
        },
    ];
    let out = apply_batch(&paths, &ops).unwrap();
    assert!(out.written);
    assert!(out.missing.is_empty());
    let t = read(&paths);
    // The host keeps its quotes and comment, the old group and the init script stay.
    assert!(t.contains("# the build box\nname = \"build\"\nhost = 'build.example.org'  # main host\nuser = \"deploy\"\ngroup = \"old\"\ninit_script = \"echo hi\"\ntags = [\"prod\"]\n"), "{t}");
    assert!(t.starts_with("# my connections\n"));
    let c = own(&paths);
    assert_eq!(c.find_ssh("db").unwrap().port, None);
    assert_eq!(c.find_ssh("db").unwrap().tags, vec!["prod".to_string()]);
    assert_eq!(c.find_ssh("build").unwrap().group.as_deref(), Some("old"));
    // RDP and WSL are untouched.
    assert!(t.contains("clipboard = false # keep"));
    assert!(t.ends_with("[[wsl]]\nname = \"Ubuntu\"\ntags = [\"x\"]\n"));
}

#[test]
fn hosts_of_ssh_config_get_an_entry_or_lose_one_that_only_repeats_it() {
    let (_d, paths) = setup("batch-cfg");
    let plain = OwnSsh {
        name: "alias".into(),
        ..OwnSsh::default()
    };
    let cfg = ssh_of(&paths, "cfg-host");
    let ops = vec![
        BatchOp::Ssh {
            old: Box::new(plain.clone()),
            new: Box::new(OwnSsh {
                durable: Some(true),
                ..plain
            }),
            from_ssh_config: true,
        },
        // The only deviation goes: the entry goes.
        BatchOp::Ssh {
            old: Box::new(cfg.clone()),
            new: Box::new(OwnSsh { user: None, ..cfg }),
            from_ssh_config: true,
        },
    ];
    apply_batch(&paths, &ops).unwrap();
    let c = own(&paths);
    assert_eq!(c.find_ssh("alias").unwrap().durable, Some(true));
    assert!(c.find_ssh("cfg-host").is_none());
    assert!(read(&paths).ends_with("[[ssh]]\nname = \"alias\"\ndurable = true\n"));
}

#[test]
fn removing_several_is_one_write_and_names_what_was_not_there() {
    let (_d, paths) = setup("batch-remove");
    let ops = vec![
        BatchOp::RemoveSsh("DB".into()),
        BatchOp::RemoveRdp("pc".into()),
        BatchOp::RemoveSsh("gone".into()),
    ];
    let out = apply_batch(&paths, &ops).unwrap();
    assert_eq!(out.missing, vec!["gone".to_string()]);
    let c = own(&paths);
    assert!(c.find_ssh("db").is_none());
    assert!(c.rdp.is_empty());
    assert!(c.find_ssh("build").is_some());
    assert!(read(&paths).starts_with("# my connections\n"));
}

#[test]
fn an_own_entry_that_vanished_is_not_created_again() {
    let (_d, paths) = setup("batch-missing");
    let gone = OwnSsh {
        name: "gone".into(),
        host: Some("h".into()),
        ..OwnSsh::default()
    };
    let out = apply_batch(
        &paths,
        &[BatchOp::Ssh {
            old: Box::new(gone.clone()),
            new: Box::new(OwnSsh {
                port: Some(1),
                ..gone
            }),
            from_ssh_config: false,
        }],
    )
    .unwrap();
    assert!(!out.written);
    assert_eq!(out.missing, vec!["gone".to_string()]);
    assert_eq!(read(&paths), FILE);
}

#[test]
fn wsl_and_rdp_change_key_by_key() {
    let (_d, paths) = setup("batch-wsl");
    let pc = own(&paths).rdp[0].clone();
    let ops = vec![
        BatchOp::Rdp {
            old: Box::new(pc.clone()),
            new: Box::new(OwnRdp {
                tags: vec!["lab".into()],
                ..pc
            }),
        },
        BatchOp::Wsl {
            name: "Ubuntu".into(),
            old: (vec!["x".into()], None),
            new: (Vec::new(), None),
        },
        BatchOp::Wsl {
            name: "Debian".into(),
            old: (Vec::new(), None),
            new: (vec!["lab".into()], Some(OpenInTab::Tab)),
        },
    ];
    apply_batch(&paths, &ops).unwrap();
    let c = own(&paths);
    assert_eq!(c.rdp[0].tags, vec!["lab".to_string()]);
    assert_eq!(c.wsl.len(), 1);
    assert_eq!(c.wsl[0].name, "Debian");
    assert_eq!(c.wsl[0].open_in_tab, Some(OpenInTab::Tab));
    assert!(read(&paths).contains("clipboard = false # keep"));
}

#[test]
fn an_invalid_file_is_left_alone() {
    let (_d, paths) = setup("batch-invalid");
    std::fs::write(paths.connections_file(), "[[ssh]]\nname = \n").unwrap();
    let err = apply_batch(&paths, &[BatchOp::RemoveSsh("build".into())]);
    assert!(err.is_err());
    assert_eq!(read(&paths), "[[ssh]]\nname = \n");
}

#[test]
fn the_rdp_overrides_of_a_linked_connection_are_added_changed_and_removed() {
    let (_d, paths) = setup("batch-rdp-override");
    let id = "team:abc/pc";
    let none = OwnRdp {
        name: id.into(),
        ..OwnRdp::default()
    };
    let with_user = OwnRdp {
        user: Some("me".into()),
        ..none.clone()
    };
    apply_batch(
        &paths,
        &[BatchOp::RdpOverride {
            old: Box::new(none.clone()),
            new: Box::new(with_user.clone()),
        }],
    )
    .unwrap();
    let c = own(&paths);
    assert_eq!(c.rdp.len(), 2);
    assert_eq!(c.rdp[1], with_user);
    let tagged = OwnRdp {
        tags: vec!["x".into()],
        ..with_user.clone()
    };
    apply_batch(
        &paths,
        &[BatchOp::RdpOverride {
            old: Box::new(with_user),
            new: Box::new(tagged.clone()),
        }],
    )
    .unwrap();
    assert_eq!(own(&paths).rdp[1], tagged);
    // An override that sets nothing goes.
    apply_batch(
        &paths,
        &[BatchOp::RdpOverride {
            old: Box::new(tagged),
            new: Box::new(none),
        }],
    )
    .unwrap();
    assert_eq!(own(&paths).rdp.len(), 1);
    assert!(read(&paths).contains("clipboard = false # keep"));
}
