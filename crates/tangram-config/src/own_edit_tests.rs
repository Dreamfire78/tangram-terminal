use super::*;
use crate::paths::testutil::TempDir;

const USER_FILE: &str = "# my connections\r\n# (hands off!)\r\n\r\n[[ssh]]\r\n# the build box\r\nname = \"build\"\r\nhost = \"build.example.org\"  # main host\r\nport = 22\r\n\r\n# a second one\r\n[[ssh]]\r\nname = \"db\"\r\nhost = \"db.example.org\"\r\n\r\n[[rdp]]\r\nname = \"pc\"\r\nhost = \"pc.example.org\"\r\n";

fn setup(tag: &str, content: &str) -> (TempDir, Paths) {
    let dir = TempDir::new(tag);
    let paths = Paths::in_home(&dir.0);
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.connections_file(), content).unwrap();
    (dir, paths)
}

fn read(paths: &Paths) -> String {
    std::fs::read_to_string(paths.connections_file()).unwrap()
}

fn ssh(name: &str) -> OwnSsh {
    OwnSsh {
        name: name.into(),
        ..OwnSsh::default()
    }
}

#[test]
fn upsert_updates_in_place_and_keeps_user_comments() {
    let (_d, paths) = setup("own-comments", USER_FILE);
    upsert_ssh(
        &paths,
        OwnSsh {
            name: "BUILD".into(),
            host: Some("build.example.org".into()),
            port: Some(2222),
            user: Some("deploy".into()),
            ..OwnSsh::default()
        },
    )
    .unwrap();
    let t = read(&paths);
    // only the port changed and the user was added; comments, order and line endings stay
    assert!(t.starts_with("# my connections\r\n# (hands off!)\r\n\r\n[[ssh]]\r\n# the build box\r\nname = \"BUILD\"\r\nhost = \"build.example.org\"  # main host\r\nport = 2222\r\n"));
    assert!(t.contains("# a second one\r\n[[ssh]]\r\nname = \"db\""));
    assert!(t.ends_with("[[rdp]]\r\nname = \"pc\"\r\nhost = \"pc.example.org\"\r\n"));
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    assert_eq!(own.ssh.len(), 2);
    assert_eq!(own.ssh[0].user.as_deref(), Some("deploy"));
    assert_eq!(own.ssh[0].port, Some(2222));
}

#[test]
fn new_entries_are_appended_and_removal_keeps_the_rest() {
    let (_d, paths) = setup("own-append", USER_FILE);
    upsert_ssh(
        &paths,
        OwnSsh {
            name: "new".into(),
            host: Some("n.example.org".into()),
            font_size: Some(13.0),
            durable: Some(true),
            ..OwnSsh::default()
        },
    )
    .unwrap();
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    let names: Vec<_> = own.ssh.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["build", "db", "new"]);
    assert_eq!(own.rdp.len(), 1);
    assert!(read(&paths).contains("font_size = 13.0"));

    assert!(remove_ssh(&paths, "NEW").unwrap());
    assert_eq!(read(&paths), USER_FILE);
    assert!(remove_ssh(&paths, "db").unwrap());
    let t = read(&paths);
    assert!(t.contains("# my connections") && t.contains("# the build box"));
    assert!(!t.contains("db.example.org"));
    assert!(t.contains("[[rdp]]"));
}

#[test]
fn rdp_and_remembered_targets_keep_comments_too() {
    let (_d, paths) = setup("own-rdp", USER_FILE);
    upsert_rdp(
        &paths,
        OwnRdp {
            name: "pc".into(),
            host: Some("pc.example.org".into()),
            port: Some(3390),
            ..OwnRdp::default()
        },
    )
    .unwrap();
    assert!(
        remember_target(&paths, "bob@h.example.org:2200")
            .unwrap()
            .is_some()
    );
    assert!(
        remember_target(&paths, "bob@h.example.org:2200")
            .unwrap()
            .is_none()
    );
    let t = read(&paths);
    assert!(t.starts_with("# my connections\r\n# (hands off!)\r\n"));
    assert!(t.contains("port = 3390"));
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    assert_eq!(own.ssh.len(), 3);
    assert_eq!(own.rdp[0].port, Some(3390));
    assert!(remove_rdp(&paths, "PC").unwrap());
    assert!(!read(&paths).contains("[[rdp]]"));
}

#[test]
fn rdp_new_fields_are_written_in_place_and_cleared_again() {
    let (_d, paths) = setup("own-rdp-fields", USER_FILE);
    upsert_rdp(
        &paths,
        OwnRdp {
            name: "PC".into(),
            host: Some("pc.example.org".into()),
            user: Some("ich".into()),
            password_secret: Some("buero".into()),
            keyboard_layout: Some("de-DE".into()),
            clipboard: Some(false),
            send_navigation_keys: Some(true),
            legacy_security: Some(true),
            send_user_name: Some(true),
            ..OwnRdp::default()
        },
    )
    .unwrap();
    let t = read(&paths);
    assert!(t.starts_with("# my connections\r\n# (hands off!)\r\n"));
    assert!(t.contains("# the build box"), "{t}");
    assert_eq!(t.matches("[[rdp]]").count(), 1, "updated in place: {t}");
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    let r = &own.rdp[0];
    assert_eq!(r.password_secret.as_deref(), Some("buero"));
    assert_eq!(r.keyboard(), RdpKeyboardLayout::Id(0x0407));
    assert!(!r.clipboard_enabled());
    assert!(r.send_navigation());
    assert!(t.contains("send_navigation_keys = true"), "{t}");
    assert!(r.legacy_security_allowed() && r.sends_user_name());
    assert!(t.contains("legacy_security = true") && t.contains("send_user_name = true"));
    // Clearing removes the keys again.
    upsert_rdp(
        &paths,
        OwnRdp {
            name: "pc".into(),
            host: Some("pc.example.org".into()),
            ..OwnRdp::default()
        },
    )
    .unwrap();
    let t = read(&paths);
    assert!(
        !t.contains("keyboard_layout")
            && !t.contains("clipboard")
            && !t.contains("send_navigation_keys")
            && !t.contains("password_secret")
            && !t.contains("legacy_security")
            && !t.contains("send_user_name")
    );
    // Both are off unless switched on.
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    assert!(!own.rdp[0].legacy_security_allowed() && !own.rdp[0].sends_user_name());
}

#[test]
fn rdp_keyboard_layout_is_read_strictly() {
    let p = Path::new("c.toml");
    let ok = |v: &str| {
        OwnConnections::parse(
            &format!("[[rdp]]\nname = \"a\"\nkeyboard_layout = \"{v}\"\n"),
            p,
        )
    };
    assert_eq!(
        ok("auto").unwrap().rdp[0].keyboard(),
        RdpKeyboardLayout::Auto
    );
    assert_eq!(
        ok("Server").unwrap().rdp[0].keyboard(),
        RdpKeyboardLayout::Server
    );
    assert_eq!(ok("de-ch").unwrap().rdp[0].keyboard().id(), Some(0x0807));
    assert_eq!(ok("0x0409").unwrap().rdp[0].keyboard().id(), Some(0x409));
    assert_eq!(ok("00000407").unwrap().rdp[0].keyboard().id(), Some(0x407));
    assert_eq!(RdpKeyboardLayout::Server.id(), Some(0));
    assert_eq!(RdpKeyboardLayout::Auto.id(), None);
    for bad in ["xx-YY", "0x0", "zz", "123456789", "0x"] {
        let e = ok(bad).unwrap_err().to_string();
        assert!(e.contains("keyboard_layout"), "{bad}: {e}");
    }
    assert!(
        OwnConnections::parse("[[rdp]]\nname = \"a\"\nclipboard = \"ja\"\n", p).is_err(),
        "clipboard must be a bool"
    );
    let r = OwnRdp::default();
    assert!(r.clipboard_enabled());
    assert_eq!(r.port_or_default(), 3389);
}

#[test]
fn example_file_documents_the_rdp_fields_without_the_old_note() {
    let t = example_connections_file();
    assert!(!t.contains("späteren Version"));
    for k in ["password_secret", "keyboard_layout", "clipboard"] {
        assert!(
            connection_fields()
                .iter()
                .any(|f| f.table == "rdp" && f.key == k),
            "{k}"
        );
    }
    assert!(t.contains("# keyboard_layout = "));
}

#[test]
fn secret_references_are_written_updated_and_removed() {
    let (_d, paths) = setup("own-secret", USER_FILE);
    upsert_ssh(
        &paths,
        OwnSsh {
            name: "db".into(),
            host: Some("db.example.org".into()),
            password_secret: Some("db-pw".into()),
            passphrase_secret: Some("db-key".into()),
            ..OwnSsh::default()
        },
    )
    .unwrap();
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    let db = own.find_ssh("db").unwrap();
    assert_eq!(db.password_secret.as_deref(), Some("db-pw"));
    assert_eq!(db.passphrase_secret.as_deref(), Some("db-key"));
    upsert_ssh(
        &paths,
        OwnSsh {
            name: "db".into(),
            host: Some("db.example.org".into()),
            password_secret: None,
            passphrase_secret: Some("other".into()),
            ..OwnSsh::default()
        },
    )
    .unwrap();
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    let db = own.find_ssh("db").unwrap();
    assert_eq!(db.password_secret, None);
    assert_eq!(db.passphrase_secret.as_deref(), Some("other"));
    assert!(!read(&paths).contains("db-pw"));
    // the model's own serialisation knows them as well
    let back = OwnConnections::parse(&own.to_toml(), Path::new("c.toml")).unwrap();
    assert_eq!(back, own);
}

#[test]
fn empty_and_missing_files_start_with_the_header() {
    let dir = TempDir::new("own-missing");
    let paths = Paths::in_home(&dir.0);
    assert!(!remove_ssh(&paths, "x").unwrap());
    assert!(!paths.connections_file().exists());
    tangram_i18n::with_language(tangram_i18n::Lang::De, || upsert_ssh(&paths, ssh("a"))).unwrap();
    let t = read(&paths);
    assert!(t.starts_with("# Verbindungen für Tangram Terminal"));
    assert!(t.contains("[[ssh]]\nname = \"a\"\n"));
    assert!(
        !t.contains("gehen eigene"),
        "old warning about lost comments"
    );
    assert!(!paths.config_dir.join("connections.toml.tmp").exists());
}

#[test]
fn resolution_passes_the_secret_names_on() {
    let (d, paths) = setup("own-resolve", USER_FILE);
    upsert_ssh(
        &paths,
        OwnSsh {
            name: "db".into(),
            host: Some("db.example.org".into()),
            password_secret: Some("db-pw".into()),
            passphrase_secret: Some("db-key".into()),
            ..OwnSsh::default()
        },
    )
    .unwrap();
    let loc = crate::ssh_config::SshLocations::with_home(d.0.join("home"));
    let c = crate::resolve::Connections::load(&paths, &loc);
    let h = c.resolve_ssh("db").unwrap();
    assert_eq!(h.app.password_secret.as_deref(), Some("db-pw"));
    assert_eq!(h.app.passphrase_secret.as_deref(), Some("db-key"));
    let h = c.resolve_ssh("build").unwrap();
    assert_eq!(h.app.password_secret, None);
}

#[test]
fn colour_scheme_of_an_ssh_config_host_lives_in_the_own_data_only() {
    // The scheme of a connection from `~/.ssh/config` is stored in `connections.toml`;
    // `~/.ssh/config` itself is never written.
    let (d, paths) = setup("own-theme", "");
    let home = d.0.join("home");
    let cfg = home.join(".ssh").join("config");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    let ssh_config = "Host web
 HostName web.example.org
 User deploy
";
    std::fs::write(&cfg, ssh_config).unwrap();
    let loc = crate::ssh_config::SshLocations::with_home(home);

    let c = crate::resolve::Connections::load(&paths, &loc);
    assert_eq!(c.resolve_ssh("web").unwrap().app.theme, None);

    upsert_ssh(
        &paths,
        OwnSsh {
            name: "web".into(),
            theme: Some("Nord".into()),
            ..OwnSsh::default()
        },
    )
    .unwrap();
    let c = crate::resolve::Connections::load(&paths, &loc);
    let h = c.resolve_ssh("web").unwrap();
    assert_eq!(h.app.theme.as_deref(), Some("Nord"));
    assert_eq!(h.hostname, "web.example.org");
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), ssh_config);
    assert!(read(&paths).contains("theme = \"Nord\""));

    // Back to "Standard": the field is removed again.
    upsert_ssh(&paths, ssh("web")).unwrap();
    assert!(!read(&paths).contains("theme"));
    let c = crate::resolve::Connections::load(&paths, &loc);
    assert_eq!(c.resolve_ssh("web").unwrap().app.theme, None);
}

#[test]
fn example_file_keeps_its_comments_when_entries_are_added() {
    let dir = TempDir::new("own-example");
    let paths = Paths::in_home(&dir.0);
    assert!(ensure_connections_file(&paths).unwrap());
    let example = example_connections_file();
    upsert_ssh(
        &paths,
        OwnSsh {
            name: "x".into(),
            host: Some("h".into()),
            ..OwnSsh::default()
        },
    )
    .unwrap();
    let t = read(&paths);
    assert!(t.starts_with(&example), "{t}");
    assert_eq!(
        OwnConnections::load(&paths.connections_file())
            .unwrap()
            .ssh
            .len(),
        1
    );
}

#[test]
fn helper_settings_are_set_alone_for_own_config_and_typed_hosts() {
    // "Nie für diesen Rechner" and the consent are stored per connection name, whichever kind the
    // connection is, without touching its other fields or the user's comments.
    let (d, paths) = setup("own-helper", USER_FILE);
    let home = d.0.join("home");
    let cfg = home.join(".ssh").join("config");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "Host web\n HostName web.example.org\n User deploy\n").unwrap();
    let loc = crate::ssh_config::SshLocations::with_home(home);

    // Own entry: only the field is added.
    set_ssh_helper(&paths, "build", Some(false), None).unwrap();
    let t = read(&paths);
    assert!(
        t.contains("name = \"build\"\r\nhost = \"build.example.org\"  # main host\r\nport = 22\r\nhelper = false\r\n"),
        "{t}"
    );
    assert!(t.starts_with("# my connections\r\n# (hands off!)\r\n"));

    // Host from ~/.ssh/config: an override with only name + helper; it still resolves to its host.
    set_ssh_helper(&paths, "web", Some(true), Some(HelperUpdate::Ask)).unwrap();
    let c = crate::resolve::Connections::load(&paths, &loc);
    let h = c.resolve_ssh("web").unwrap();
    assert_eq!(h.hostname, "web.example.org");
    assert_eq!(h.app.helper, Some(true));
    assert_eq!(h.app.helper_update, Some(HelperUpdate::Ask));
    assert!(read(&paths).contains("helper_update = \"ask\""));

    // Typed target: remembered on connect, then the field is set on that entry.
    remember_target(&paths, "tangramtest@127.0.0.1:2222").unwrap();
    set_ssh_helper(&paths, "tangramtest@127.0.0.1:2222", Some(false), None).unwrap();
    let c = crate::resolve::Connections::load(&paths, &loc);
    let h = c.resolve_ssh("tangramtest@127.0.0.1:2222").unwrap();
    assert_eq!(
        (h.hostname.as_str(), h.port, h.user.as_str()),
        ("127.0.0.1", 2222, "tangramtest")
    );
    assert_eq!(h.app.helper, Some(false));

    // Typed target without an entry (remembering failed or was undone): it still resolves to its host.
    set_ssh_helper(&paths, "u@h:2200", Some(false), None).unwrap();
    let c = crate::resolve::Connections::load(&paths, &loc);
    let h = c.resolve_ssh("u@h:2200").unwrap();
    assert_eq!(
        (h.hostname.as_str(), h.port, h.user.as_str()),
        ("h", 2200, "u")
    );
    assert_eq!(h.app.helper, Some(false));

    // Back to "ask": the fields go again, the rest stays.
    set_ssh_helper(&paths, "build", None, None).unwrap();
    set_ssh_helper(&paths, "web", Some(true), None).unwrap();
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    let b = own.find_ssh("build").unwrap();
    assert_eq!((b.helper, b.port), (None, Some(22)));
    assert_eq!(own.find_ssh("web").unwrap().helper_update, None);
    // A value the program does not know is an error of the file, like other fields.
    assert!(
        OwnConnections::parse(
            "[[ssh]]\nname = \"x\"\nhelper_update = \"sometimes\"\n",
            &paths.connections_file()
        )
        .is_err()
    );
}

#[test]
fn durable_choice_is_stored_per_connection_and_old_files_still_load() {
    // `durable` = not set (ask at every new shell), `true` (always durable), `false` (always normal).
    // Files written before (with or without the key) load unchanged.
    for (line, want) in [
        ("", None),
        ("durable = true\n", Some(true)),
        ("durable = false\n", Some(false)),
    ] {
        let own = OwnConnections::parse(
            &format!("[[ssh]]\nname = \"x\"\nhost = \"h\"\n{line}"),
            std::path::Path::new("connections.toml"),
        )
        .unwrap();
        assert_eq!(own.find_ssh("x").unwrap().durable, want, "{line}");
    }
    let (d, paths) = setup("own-durable", USER_FILE);
    let home = d.0.join("home");
    let cfg = home.join(".ssh").join("config");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "Host web\n HostName web.example.org\n").unwrap();
    let loc = crate::ssh_config::SshLocations::with_home(home);
    // Own entry: only the field changes, comments and other fields stay.
    set_ssh_durable(&paths, "build", Some(true)).unwrap();
    let t = read(&paths);
    assert!(t.contains("port = 22\r\ndurable = true\r\n"), "{t}");
    assert!(t.starts_with("# my connections\r\n# (hands off!)\r\n"));
    // Host from ~/.ssh/config: an override entry with name + durable; it still resolves to its host.
    set_ssh_durable(&paths, "web", Some(false)).unwrap();
    let c = crate::resolve::Connections::load(&paths, &loc);
    let h = c.resolve_ssh("web").unwrap();
    assert_eq!(
        (h.hostname.as_str(), h.app.durable),
        ("web.example.org", Some(false))
    );
    // Back to "ask": the key goes.
    set_ssh_durable(&paths, "build", None).unwrap();
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    let b = own.find_ssh("build").unwrap();
    assert_eq!((b.durable, b.port), (None, Some(22)));
}

fn rdp_target(s: &str) -> RdpTarget {
    crate::resolve::parse_rdp_target(s).unwrap()
}

#[test]
fn typed_rdp_target_matches_an_entry_by_host_port_user_and_domain() {
    let e = OwnRdp {
        name: "pc".into(),
        host: Some("PC.example.org".into()),
        user: Some("Bob".into()),
        domain: Some("CORP".into()),
        ..OwnRdp::default()
    };
    assert!(e.is_target(&rdp_target(r"rdp://corp\bob@pc.example.org:3389")));
    assert!(!e.is_target(&rdp_target(r"rdp://bob@pc.example.org")));
    assert!(!e.is_target(&rdp_target(r"rdp://corp\bob@pc.example.org:3390")));
    assert!(!e.is_target(&rdp_target(r"rdp://corp\alice@pc.example.org")));
    assert!(!e.is_target(&rdp_target("rdp://pc.example.org")));
    let bare = OwnRdp {
        host: Some("h".into()),
        ..OwnRdp::default()
    };
    assert!(bare.is_target(&rdp_target("rdp://h")));
    assert!(!bare.is_target(&rdp_target("rdp://u@h")));
}

#[test]
fn new_rdp_entry_for_a_typed_target_gets_a_free_name() {
    let t = rdp_target("rdp://bob@h:3391");
    let e = OwnRdp::for_target(&[], &[], &t);
    assert_eq!(e.name, "h");
    assert_eq!(
        (e.host.as_deref(), e.port, e.user.as_deref(), e.domain),
        (Some("h"), Some(3391), Some("bob"), None)
    );
    let taken = |n: &str| OwnRdp {
        name: n.into(),
        ..OwnRdp::default()
    };
    assert_eq!(OwnRdp::for_target(&[taken("H")], &[], &t).name, "bob@h");
    assert_eq!(
        OwnRdp::for_target(&[taken("h"), taken("bob@h")], &[], &t).name,
        "bob@h:3391"
    );
    assert_eq!(
        OwnRdp::for_target(&[taken("h"), taken("bob@h")], &["bob@h:3391"], &t).name,
        "bob@h:3391 (2)"
    );
}

#[test]
fn remembering_a_typed_rdp_target_adds_once_and_keeps_comments() {
    let (_d, paths) = setup("own-rdp-typed", USER_FILE);
    let entry = OwnRdp::for_target(&[], &[], &rdp_target(r"rdp://CORP\bob@new.example.org"));
    assert!(remember_rdp(&paths, &entry).unwrap());
    assert!(!remember_rdp(&paths, &entry).unwrap());
    let t = read(&paths);
    assert!(t.starts_with("# my connections\r\n# (hands off!)\r\n"));
    assert!(t.contains("# the build box"));
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    assert_eq!(own.rdp.len(), 2);
    assert_eq!(own.rdp[1].domain.as_deref(), Some("CORP"));
    assert_eq!(own.rdp[1].user.as_deref(), Some("bob"));
    // An entry of the same name is never overwritten.
    let other = OwnRdp {
        host: Some("elsewhere".into()),
        ..entry
    };
    assert!(!remember_rdp(&paths, &other).unwrap());
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    assert_eq!(own.rdp[1].host.as_deref(), Some("new.example.org"));
}

#[test]
fn tags_live_in_the_own_file_for_ssh_config_hosts_wsl_and_rdp() {
    use crate::resolve::{ConnectionKind, Connections, all_connections};
    let (d, paths) = setup("own-tags", USER_FILE);
    let home = d.0.join("home");
    let cfg = home.join(".ssh").join("config");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    let ssh_config = "Host web\n HostName web.example.org\n";
    std::fs::write(&cfg, ssh_config).unwrap();
    let loc = crate::ssh_config::SshLocations::with_home(home);

    // An old file without any tag loads as before: nobody has a tag.
    let c = Connections::load(&paths, &loc);
    let all = all_connections(&[], &[], &c);
    assert!(all.iter().all(|e| e.tags.is_empty()));

    // A host of ~/.ssh/config gets its tags as an override; ~/.ssh/config stays as it is.
    upsert_ssh(
        &paths,
        OwnSsh {
            name: "web".into(),
            tags: vec!["kundeA".into(), "prod".into()],
            ..OwnSsh::default()
        },
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), ssh_config);
    upsert_rdp(
        &paths,
        OwnRdp {
            name: "pc".into(),
            host: Some("pc.example.org".into()),
            tags: vec!["kundeA".into()],
            ..OwnRdp::default()
        },
    )
    .unwrap();
    set_wsl_options(&paths, "Ubuntu", &["dev".to_owned()], None).unwrap();
    // The comments of the user's file are still there.
    assert!(read(&paths).contains("# my connections"));
    assert!(read(&paths).contains("tags = [\"kundeA\", \"prod\"]"));

    let c = Connections::load(&paths, &loc);
    let wsl = [crate::wsl::WslDistribution::new("Ubuntu", true)];
    let all = all_connections(&[], &wsl, &c);
    let tags = |id: &str, kind: ConnectionKind| {
        all.iter()
            .find(|e| e.id == id && e.kind == kind)
            .map(|e| e.tags.clone())
    };
    assert_eq!(
        tags("web", ConnectionKind::Ssh),
        Some(vec!["kundeA".to_owned(), "prod".to_owned()])
    );
    assert_eq!(
        tags("pc", ConnectionKind::Rdp),
        Some(vec!["kundeA".to_owned()])
    );
    assert_eq!(
        tags("Ubuntu", ConnectionKind::Wsl),
        Some(vec!["dev".to_owned()])
    );
    assert_eq!(tags("build", ConnectionKind::Ssh), Some(Vec::new()));

    // Removing the tags removes the WSL entry again.
    set_wsl_options(&paths, "ubuntu", &[], None).unwrap();
    assert!(!read(&paths).contains("[[wsl]]"));
}

#[test]
fn a_group_of_an_older_version_is_ignored_but_kept() {
    use crate::resolve::{Connections, all_connections};
    let file = "[[ssh]]\nname = \"a\"\nhost = \"a.example.org\"\ngroup = \"Kunde A/Prod\"\n\n\
                [[rdp]]\nname = \"pc\"\nhost = \"pc\"\ngroup = \"Büro\"\n\n\
                [[wsl]]\nname = \"Ubuntu\"\ngroup = \"X/Y\"\n";
    let (d, paths) = setup("own-legacy-group", file);
    let loc = crate::ssh_config::SshLocations::with_home(d.0.join("home"));
    let c = Connections::load(&paths, &loc);
    let wsl = [crate::wsl::WslDistribution::new("Ubuntu", true)];
    assert!(
        all_connections(&[], &wsl, &c)
            .iter()
            .all(|e| e.tags.is_empty())
    );
    // Writing tags keeps the group key of every kind of entry.
    let mut a = c.own.find_ssh("a").unwrap().clone();
    a.tags = vec!["prod".into()];
    upsert_ssh(&paths, a).unwrap();
    let mut pc = c.own.rdp[0].clone();
    pc.tags = vec!["office".into()];
    upsert_rdp(&paths, pc).unwrap();
    set_wsl_options(&paths, "Ubuntu", &["dev".to_owned()], None).unwrap();
    let t = read(&paths);
    for g in ["Kunde A/Prod", "Büro", "X/Y"] {
        assert!(t.contains(&format!("group = \"{g}\"")), "{t}");
    }
    assert_eq!(t.matches("tags = ").count(), 3, "{t}");
    // Without tags and options a WSL entry that still holds a group stays.
    set_wsl_options(&paths, "Ubuntu", &[], None).unwrap();
    let t = read(&paths);
    assert!(
        t.contains("[[wsl]]") && t.contains("group = \"X/Y\"") && !t.contains("dev"),
        "{t}"
    );
}

#[test]
fn open_in_tab_is_written_only_when_set_and_read_back() {
    let (_d, paths) = setup("open-in-tab", USER_FILE);
    // Not set: nothing new in the file.
    upsert_ssh(&paths, ssh("db")).unwrap();
    assert!(!read(&paths).contains("open_in_tab"));
    upsert_ssh(
        &paths,
        OwnSsh {
            open_in_tab: Some(OpenInTab::Tab),
            ..ssh("db")
        },
    )
    .unwrap();
    upsert_rdp(
        &paths,
        OwnRdp {
            name: "pc".into(),
            host: Some("pc.example.org".into()),
            open_in_tab: Some(OpenInTab::Beside),
            ..OwnRdp::default()
        },
    )
    .unwrap();
    set_wsl_options(&paths, "Ubuntu", &[], Some(OpenInTab::Tab)).unwrap();
    let t = read(&paths);
    assert!(t.contains("open_in_tab = \"tab\""), "{t}");
    assert!(t.contains("open_in_tab = \"beside\""), "{t}");
    let own = OwnConnections::load(&paths.connections_file()).unwrap();
    let c = crate::Connections {
        ssh_config: Default::default(),
        own,
        locations: None,
        own_known_hosts: None,
        warnings: Vec::new(),
    };
    assert_eq!(c.ssh_open_in_tab("DB"), Some(OpenInTab::Tab));
    assert_eq!(c.ssh_open_in_tab("build"), None);
    assert_eq!(c.rdp_open_in_tab("pc"), Some(OpenInTab::Beside));
    assert_eq!(c.wsl_open_in_tab("ubuntu"), Some(OpenInTab::Tab));
    assert_eq!(c.wsl_open_in_tab("Debian"), None);
    // A WSL entry keeps its tags when the option goes away; without both it is removed.
    let ab = ["A".to_owned(), "B".to_owned()];
    set_wsl_options(&paths, "Ubuntu", &ab, Some(OpenInTab::Tab)).unwrap();
    set_wsl_options(&paths, "Ubuntu", &ab, None).unwrap();
    let t = read(&paths);
    assert!(t.contains("tags = [\"A\", \"B\"]"), "{t}");
    assert_eq!(t.matches("open_in_tab").count(), 2, "{t}");
    set_wsl_options(&paths, "Ubuntu", &[], None).unwrap();
    assert!(!read(&paths).contains("[[wsl]]"));
    // The rule: the connection's own setting wins, both ways.
    assert!(OpenInTab::effective(None, true));
    assert!(!OpenInTab::effective(None, false));
    assert!(OpenInTab::effective(Some(OpenInTab::Tab), false));
    assert!(!OpenInTab::effective(Some(OpenInTab::Beside), true));
    // An unknown value is refused like the other strict errors.
    let bad = "[[ssh]]\nname = \"a\"\nopen_in_tab = \"x\"\n";
    assert!(OwnConnections::parse(bad, std::path::Path::new("c.toml")).is_err());
}
