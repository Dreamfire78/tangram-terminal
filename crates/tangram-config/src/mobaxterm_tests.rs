//! Tests of the MobaXterm import with made-up example files (no real export was available).

use super::*;

/// The first group of settings with `fields` set (all other fields empty), `len` fields long.
fn group(len: usize, fields: &[(usize, &str)]) -> String {
    let mut v = vec![String::new(); len];
    for (i, s) in fields {
        v[*i] = (*s).to_owned();
    }
    v.join("%")
}

/// A session line as MobaXterm writes it: flag, icon, settings, terminal, start mode, comment, tab color.
fn line(name: &str, settings: &str) -> String {
    format!("{name}=#109#{settings}#MobaFont%10%0%0%-1%15#0# #-1")
}

fn ssh(fields: &[(usize, &str)]) -> String {
    let mut f = vec![(0, "0")];
    f.extend_from_slice(fields);
    group(38, &f)
}

fn rdp(fields: &[(usize, &str)]) -> String {
    let mut f = vec![(0, "4")];
    f.extend_from_slice(fields);
    group(32, &f)
}

fn file(lines: &[String]) -> String {
    let mut s = String::from("[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n");
    for l in lines {
        s.push_str(l);
        s.push_str("\r\n");
    }
    s
}

fn no_files(_: &str) -> KeyState {
    KeyState::Missing
}

fn all_files(_: &str) -> KeyState {
    KeyState::Present
}

fn one(text: &str) -> ImportItem {
    let items = plan(&parse(text, "C"), &[], &all_files);
    assert_eq!(items.len(), 1, "{items:?}");
    items.into_iter().next().unwrap_or_else(|| unreachable!())
}

fn ssh_entry(item: &ImportItem) -> &OwnSsh {
    match &item.entry {
        Some(ImportEntry::Ssh(e)) => e,
        other => panic!("not SSH: {other:?}"),
    }
}

fn rdp_entry(item: &ImportItem) -> &OwnRdp {
    match &item.entry {
        Some(ImportEntry::Rdp(e)) => e,
        other => panic!("not RDP: {other:?}"),
    }
}

#[test]
fn sections_and_folders() {
    let text = "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n".to_owned()
        + &line("top", &ssh(&[(1, "top.example.test")]))
        + "\r\n\r\n[Bookmarks_1]\r\nSubRep=Kunde A\\Prod, Web\r\nImgNum=41\r\n"
        + &line("web1", &ssh(&[(1, "web1.example.test")]))
        + "\r\n[Bookmarks_12]\r\nSubRep=Lab\r\nImgNum=41\r\n"
        + &line("lab", &rdp(&[(1, "lab.example.test")]))
        + "\r\n[Bookmarks_x]\r\n"
        + &line("ignored", &ssh(&[(1, "x.example.test")]))
        + "\r\n";
    let f = parse(&text, "C");
    let names: Vec<&str> = f.sessions.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["top", "web1", "lab"]);
    assert!(f.sessions[0].folder.is_empty());
    assert_eq!(f.sessions[1].folder, ["Kunde A", "Prod, Web"]);
    let items = plan(&f, &[], &all_files);
    assert!(ssh_entry(&items[0]).tags.is_empty());
    assert_eq!(ssh_entry(&items[1]).tags, ["Kunde-A/Prod--Web"]);
    assert_eq!(items[1].folder, "Kunde A\\Prod, Web");
    assert_eq!(rdp_entry(&items[2]).tags, ["Lab"]);
}

#[test]
fn only_bookmark_sections_of_the_ini_are_read() {
    let text = "[Misc]\r\nSomething=#109#0%secret.example.test%22#x\r\n".to_owned()
        + "[Passwords]\r\nssh22:user@host.example.test=NotAPasswordJustData\r\n"
        + "[Credentials]\r\nmine=user:data\r\n"
        + "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n"
        + &line("only", &ssh(&[(1, "only.example.test")]))
        + "\r\n[Sesspanel]\r\nx=#109#0%other.example.test#x\r\n";
    let f = parse(&text, "C");
    assert_eq!(f.sessions.len(), 1);
    assert_eq!(f.sessions[0].host, "only.example.test");
}

#[test]
fn windows_1252_and_utf8() {
    let mut bytes = b"[Bookmarks]\r\nSubRep=B\xfcro\r\n".to_vec();
    bytes.extend_from_slice(b"Caf\xe9 \x80=#109#0%cafe.example.test%22%m\xfcller#x\r\n");
    let text = decode_bytes(&bytes);
    let f = parse(&text, "C");
    assert_eq!(f.sessions[0].name, "Café €");
    assert_eq!(f.sessions[0].folder, ["Büro"]);
    assert_eq!(f.sessions[0].user, "müller");
    // UTF-8 with a BOM stays UTF-8.
    let utf8 = "\u{feff}[Bookmarks]\r\nCafé=#109#0%h.example.test#x\r\n";
    let f = parse(&decode_bytes(utf8.as_bytes()), "C");
    assert_eq!(f.sessions[0].name, "Café");
    // The unused bytes of Windows-1252 do not break anything.
    assert_eq!(
        decode_bytes(&[0x81, 0x8d, 0x8f, 0x90, 0x9d]),
        "\u{fffd}".repeat(5)
    );
}

#[test]
fn replacement_tokens() {
    let text = file(&[line(
        "a__PTVIRG__b__DIEZE__c",
        &ssh(&[
            (1, "h.example.test"),
            (3, "u__PERCENT__x__DBLQUO__"),
            (14, "_CurrentDrive_:\\keys\\id__PIPE__x"),
        ]),
    )]);
    let f = parse(&text, "D");
    let s = &f.sessions[0];
    assert_eq!(s.name, "a;b#c");
    assert_eq!(s.user, "u%x\"");
    assert_eq!(s.key, "D:\\keys\\id|x");
    assert_eq!(s.drive_assumed.as_deref(), Some("D"));
    let item = plan(&f, &[], &all_files).remove(0);
    assert!(item.notes.contains(&ImportNote::DriveAssumed("D".into())));
    assert_eq!(item.status, ImportStatus::WithNotes);
}

#[test]
fn drive_of_the_import_file() {
    assert_eq!(drive_of(Path::new("e:\\Export\\s.mxtsessions")), "E");
    assert_eq!(drive_of(Path::new("/home/x/s.mxtsessions")), "C");
}

#[test]
fn older_versions_with_fewer_fields() {
    // Only type, host, port and user; no terminal part, comment or color.
    let item = one("[Bookmarks]\nold=#109#0%old.example.test%2222%admin\n");
    let e = ssh_entry(&item);
    assert_eq!(e.host.as_deref(), Some("old.example.test"));
    assert_eq!(e.port, Some(2222));
    assert_eq!(e.user.as_deref(), Some("admin"));
    assert_eq!(item.status, ImportStatus::New);
    // RDP without expert settings.
    let item = one("[Bookmarks]\nwin=#91#4%win.example.test%3389%bob\n");
    assert_eq!(rdp_entry(&item).port, None);
    assert_eq!(item.status, ImportStatus::New);
}

#[test]
fn broken_input_never_panics() {
    let samples: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"\xff\xfe\x00[\x00B".to_vec(),
        b"[Bookmarks".to_vec(),
        b"[Bookmarks]\n=\n==\n#\nx=#\nx=##\nx=###\nx=#1#%%%\nx=#1#0\nx=#1#4%\n".to_vec(),
        b"[Bookmarks]\nx=#1#0%h%99999999999999999999%u\ny=#1#0%h%-1\n".to_vec(),
        (0u8..=255).cycle().take(5000).collect(),
        "[Bookmarks]\nüñí=#1#0%ü.example%%\u{0}\n"
            .as_bytes()
            .to_vec(),
    ];
    for bytes in samples {
        let f = parse(&decode_bytes(&bytes), "C");
        let items = plan(&f, &[], &no_files);
        for i in &items {
            let _ = i.target();
            let _ = i.status.clone();
        }
    }
    let items = plan(
        &parse("[Bookmarks]\nx=#1#\ny=#1#0%h%0\nz=#1#0%h%abc\n", "C"),
        &[],
        &no_files,
    );
    assert_eq!(
        items[0].status,
        ImportStatus::Unusable(Unusable::Unreadable)
    );
    assert_eq!(
        items[1].status,
        ImportStatus::Unusable(Unusable::BadPort("0".into()))
    );
    assert_eq!(
        items[2].status,
        ImportStatus::Unusable(Unusable::BadPort("abc".into()))
    );
}

#[test]
fn ssh_fields() {
    let item = one(&file(&[line(
        "Web Server",
        &ssh(&[
            (1, "web.example.test"),
            (2, "22"),
            (3, "deploy"),
            (14, "C:\\Users\\x\\.ssh\\id_ed25519"),
        ]),
    )]));
    assert_eq!(item.status, ImportStatus::New);
    assert_eq!(
        ssh_entry(&item),
        &OwnSsh {
            name: "Web Server".into(),
            host: Some("web.example.test".into()),
            user: Some("deploy".into()),
            identity_file: Some("C:\\Users\\x\\.ssh\\id_ed25519".into()),
            ..OwnSsh::default()
        },
        "the default port is not written"
    );
    assert_eq!(item.target(), "deploy@web.example.test");
    // An empty name is the host.
    let item = one(&file(&[line(" ", &ssh(&[(1, "h.example.test")]))]));
    assert_eq!(
        item.entry.as_ref().map(ImportEntry::name),
        Some("h.example.test")
    );
}

#[test]
fn ssh_gateways_become_proxy_jump() {
    let item = one(&file(&[line(
        "inner",
        &ssh(&[
            (1, "10.0.0.5"),
            (
                8,
                "jump1.example.test__PIPE__jump2.example.test__PIPE__fe80::1",
            ),
            (9, "22__PIPE__2222__PIPE__2200"),
            (10, "alice__PIPE____PIPE__carol"),
        ]),
    )]));
    assert_eq!(
        ssh_entry(&item).proxy_jump.as_deref(),
        Some("alice@jump1.example.test,jump2.example.test:2222,carol@[fe80::1]:2200")
    );
    assert_eq!(item.status, ImportStatus::New);
    // One gateway is a plain value.
    let item = one(&file(&[line(
        "x",
        &ssh(&[(1, "h"), (8, "gw.example.test"), (9, "22"), (10, "")]),
    )]));
    assert_eq!(
        ssh_entry(&item).proxy_jump.as_deref(),
        Some("gw.example.test")
    );
}

#[test]
fn rdp_fields_and_domain() {
    let item = one(&file(&[line(
        "Terminal server",
        &rdp(&[(1, "ts.example.test"), (2, "3390"), (3, "CORP\\jdoe")]),
    )]));
    let e = rdp_entry(&item);
    assert_eq!(e.host.as_deref(), Some("ts.example.test"));
    assert_eq!(e.port, Some(3390));
    assert_eq!(e.user.as_deref(), Some("jdoe"));
    assert_eq!(e.domain.as_deref(), Some("CORP"));
    assert_eq!(item.notes, [ImportNote::DomainSplit("CORP".into())]);
    assert_eq!(item.target(), "CORP\\jdoe@ts.example.test:3390");
    // Without a domain; the default port is not written.
    let item = one(&file(&[line(
        "pc",
        &rdp(&[(1, "pc.example.test"), (2, "3389"), (3, "anna")]),
    )]));
    let e = rdp_entry(&item);
    assert_eq!((e.port, e.domain.as_deref()), (None, None));
    assert_eq!(item.status, ImportStatus::New);
}

#[test]
fn the_type_comes_from_the_settings_not_from_the_icon() {
    // Icon 91 is RDP's in MobaXterm, but the settings say SSH.
    let text = "[Bookmarks]\nx=#91#0%h.example.test\n";
    assert_eq!(parse(text, "C").sessions[0].kind, Some(MxKind::Ssh));
}

#[test]
fn notes_for_what_is_not_imported() {
    let text = file(&[
        line(
            "rdp-gw",
            &rdp(&[(1, "a.example.test"), (20, "gw.example.test")]),
        ),
        line(
            "rdp-expert",
            &rdp(&[(1, "b.example.test"), (31, "0110,2,gw2.example.test,,")]),
        ),
        line(
            "rdp-tunnel",
            &rdp(&[
                (1, "c.example.test"),
                (13, "jump.example.test"),
                (14, "22"),
                (15, "u"),
                (18, "C:\\k\\gw"),
            ]),
        ),
        line("ssh-proxy", &ssh(&[(1, "d.example.test"), (19, "2")])),
        line(
            "ssh-gw-key",
            &ssh(&[(1, "e.example.test"), (8, "j"), (15, "C:\\k\\j")]),
        ),
        line("ssh-cmd", &ssh(&[(1, "f.example.test"), (7, "htop -d 10")])),
        line("rdp-cmd", &rdp(&[(1, "g.example.test"), (12, "notepad")])),
        line(
            "ppk",
            &ssh(&[(1, "h.example.test"), (14, "C:\\k\\mine.PPK")]),
        ),
        line(
            "missing",
            &ssh(&[(1, "i.example.test"), (14, "C:\\k\\gone")]),
        ),
        line("telnet", &group(10, &[(0, "1"), (1, "j.example.test")])),
        line("nohost", &ssh(&[(2, "22")])),
        line("badhost", &ssh(&[(1, "a b")])),
    ]);
    let items = plan(&parse(&text, "C"), &[], &|p: &str| {
        if p.ends_with("gone") {
            KeyState::Missing
        } else {
            KeyState::Present
        }
    });
    let notes = |i: usize| items[i].notes.clone();
    assert_eq!(notes(0), [ImportNote::RdpGateway("gw.example.test".into())]);
    assert_eq!(
        notes(1),
        [ImportNote::RdpGateway("gw2.example.test".into())]
    );
    assert_eq!(
        notes(2),
        [ImportNote::GatewayKey, ImportNote::RdpSshTunnel],
        "the tunnel is reported, not taken over"
    );
    assert_eq!(notes(3), [ImportNote::Proxy]);
    assert_eq!(notes(4), [ImportNote::GatewayKey]);
    assert_eq!(notes(5), [ImportNote::StartCommand]);
    assert_eq!(notes(6), [ImportNote::StartCommand]);
    // PuTTY keys are taken over like the others.
    assert!(notes(7).is_empty());
    assert_eq!(
        ssh_entry(&items[7]).identity_file.as_deref(),
        Some("C:\\k\\mine.PPK")
    );
    assert_eq!(notes(8), [ImportNote::KeyMissing("C:\\k\\gone".into())]);
    assert_eq!(
        ssh_entry(&items[8]).identity_file.as_deref(),
        Some("C:\\k\\gone")
    );
    for (i, item) in items.iter().enumerate().take(9) {
        let status = if i == 7 {
            ImportStatus::New
        } else {
            ImportStatus::WithNotes
        };
        assert_eq!(item.status, status, "{i}");
        assert!(item.checked_by_default() && item.selectable());
    }
    assert_eq!(
        items[9].status,
        ImportStatus::Unusable(Unusable::OtherType("1".into()))
    );
    assert_eq!(items[10].status, ImportStatus::Unusable(Unusable::NoHost));
    assert_eq!(
        items[11].status,
        ImportStatus::Unusable(Unusable::BadHost("a b".into()))
    );
    for item in &items[9..=11] {
        assert!(!item.selectable() && !item.checked_by_default());
    }
    // Every note and reason has a text in both languages.
    for i in &items {
        for n in &i.notes {
            assert!(!n.text().resolve_in(tangram_i18n::Lang::De).is_empty());
        }
        if let ImportStatus::Unusable(u) = &i.status {
            assert!(!u.text().resolve_in(tangram_i18n::Lang::En).is_empty());
        }
    }
}

#[test]
fn expert_settings_switch_the_gateway_on_without_a_server() {
    let item = one(&file(&[line(
        "x",
        &rdp(&[(1, "h.example.test"), (31, "0,1")]),
    )]));
    assert_eq!(item.notes, [ImportNote::RdpGateway(String::new())]);
    // "never" with no server: nothing to report.
    let item = one(&file(&[line(
        "y",
        &rdp(&[(1, "h.example.test"), (31, "0,0,,")]),
    )]));
    assert!(item.notes.is_empty());
}

#[test]
fn existing_targets_and_names() {
    let existing = [
        ExistingTarget {
            name: "web".into(),
            rdp: false,
            host: "WEB.example.test".into(),
            port: 22,
            user: None,
        },
        ExistingTarget {
            name: "db".into(),
            rdp: false,
            host: "db.example.test".into(),
            port: 22,
            user: Some("root".into()),
        },
        ExistingTarget {
            name: "desk".into(),
            rdp: true,
            host: "desk.example.test".into(),
            port: 3389,
            user: None,
        },
    ];
    let text = file(&[
        // Same target as "web": already present.
        line("web", &ssh(&[(1, "web.example.test"), (3, "anyone")])),
        // Name "db" is taken by another target: renamed.
        line("DB", &ssh(&[(1, "db2.example.test")])),
        // Same host as "db" but another user: new.
        line("db-admin", &ssh(&[(1, "db.example.test"), (3, "admin")])),
        // Same host as the RDP entry, but SSH: new.
        line("desk-ssh", &ssh(&[(1, "desk.example.test")])),
        // RDP, same target: already present.
        line("Desk", &rdp(&[(1, "desk.example.test")])),
        // Two sessions with the same name in different folders.
        line("twin", &ssh(&[(1, "t1.example.test")])),
        line("twin", &ssh(&[(1, "t2.example.test")])),
    ]);
    let items = plan(&parse(&text, "C"), &existing, &all_files);
    assert_eq!(items[0].status, ImportStatus::Exists("web".into()));
    assert!(!items[0].checked_by_default() && items[0].selectable());
    assert_eq!(items[1].status, ImportStatus::WithNotes);
    assert_eq!(items[1].notes, [ImportNote::Renamed("DB (2)".into())]);
    assert_eq!(items[2].status, ImportStatus::New);
    assert_eq!(items[3].status, ImportStatus::New);
    assert_eq!(items[4].status, ImportStatus::Exists("desk".into()));
    assert_eq!(items[5].status, ImportStatus::New);
    assert_eq!(items[6].notes, [ImportNote::Renamed("twin (2)".into())]);
    // Every entry has a name of its own.
    let mut names: Vec<String> = items
        .iter()
        .filter_map(|i| i.entry.as_ref().map(|e| e.name().to_lowercase()))
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), items.len());
    assert!(!names.contains(&"web".to_owned()) && !names.contains(&"desk".to_owned()));
}

#[test]
fn folder_tags() {
    assert_eq!(folder_tag(&[]), None);
    assert_eq!(
        folder_tag(&["#Kunden".into(), "Firma A".into()]),
        Some("Kunden/Firma-A".into())
    );
    // The tag survives the tag field unchanged.
    let tag = folder_tag(&["a b".into(), "c,d".into()]).unwrap_or_default();
    assert_eq!(crate::normalize_tags(&tag), std::slice::from_ref(&tag));
}

#[test]
fn many_sessions() {
    let lines: Vec<String> = (0..200)
        .map(|i| {
            line(
                &format!("s{i}"),
                &ssh(&[(1, &format!("h{i}.example.test"))]),
            )
        })
        .collect();
    let items = plan(&parse(&file(&lines), "C"), &[], &all_files);
    assert_eq!(items.len(), 200);
    assert!(items.iter().all(|i| i.status == ImportStatus::New));
}

mod write {
    use super::*;
    use crate::own::import_entries;
    use crate::paths::Paths;
    use crate::paths::testutil::TempDir;

    fn paths() -> (TempDir, Paths) {
        let dir = TempDir::new("mxt-import");
        let p = Paths::in_home(&dir.0);
        if let Some(parent) = p.connections_file().parent() {
            std::fs::create_dir_all(parent).unwrap_or_else(|e| panic!("{e}"));
        }
        (dir, p)
    }

    #[test]
    fn appends_and_keeps_what_is_there() {
        let (_dir, p) = paths();
        let before =
            "# my comment\n[[ssh]]\nname = \"web\" # inline\nhost = \"web.example.test\"\n";
        std::fs::write(p.connections_file(), before).unwrap_or_else(|e| panic!("{e}"));
        let text = file(&[
            line("web", &ssh(&[(1, "other.example.test")])),
            line("new", &ssh(&[(1, "n.example.test"), (2, "2200"), (3, "u")])),
            line("pc", &rdp(&[(1, "pc.example.test"), (3, "D\\u")])),
        ]);
        let items = plan(&parse(&text, "C"), &[], &all_files);
        // Without "existing" the first keeps its name "web": the write leaves it out instead of changing "web".
        let entries: Vec<ImportEntry> = items.into_iter().filter_map(|i| i.entry).collect();
        let n = import_entries(&p, &entries).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(n, 2);
        let after = std::fs::read_to_string(p.connections_file()).unwrap_or_else(|e| panic!("{e}"));
        assert!(after.starts_with(before), "{after}");
        let own = crate::OwnConnections::parse(&after, &p.connections_file())
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(own.ssh.len(), 2);
        assert_eq!(own.ssh[0].host.as_deref(), Some("web.example.test"));
        assert_eq!(own.ssh[1].port, Some(2200));
        assert_eq!(own.rdp[0].domain.as_deref(), Some("D"));
        assert!(!after.contains("password"));
        // Nothing to add: the file is not written again.
        assert_eq!(import_entries(&p, &[]).unwrap_or_else(|e| panic!("{e}")), 0);
    }

    #[test]
    fn an_invalid_file_is_left_alone() {
        let (_dir, p) = paths();
        std::fs::write(p.connections_file(), "[[ssh]\nbroken").unwrap_or_else(|e| panic!("{e}"));
        let entries = vec![ImportEntry::Ssh(OwnSsh {
            name: "x".into(),
            host: Some("x".into()),
            ..OwnSsh::default()
        })];
        assert!(import_entries(&p, &entries).is_err());
        let after = std::fs::read_to_string(p.connections_file()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(after, "[[ssh]\nbroken");
    }
}

#[test]
fn key_files_on_the_network_or_relative_are_reported_as_not_checked() {
    let text = file(&[
        line(
            "unc",
            &ssh(&[(1, "a.example.test"), (14, "\\\\srv\\share\\id")]),
        ),
        line("rel", &ssh(&[(1, "b.example.test"), (14, "keys\\id")])),
        line(
            "ppk",
            &ssh(&[(1, "c.example.test"), (14, "\\\\srv\\s\\k.ppk")]),
        ),
        line(
            "again",
            &ssh(&[(1, "d.example.test"), (14, "\\\\srv\\share\\id")]),
        ),
    ]);
    let f = parse(&text, "C");
    // Each key is named once, PuTTY keys too.
    assert_eq!(
        key_paths(&f),
        ["\\\\srv\\share\\id", "keys\\id", "\\\\srv\\s\\k.ppk"]
    );
    let items = plan(&f, &[], &|p: &str| {
        if p.starts_with("\\\\") {
            KeyState::Network
        } else {
            KeyState::NotChecked
        }
    });
    assert_eq!(
        items[0].notes,
        [ImportNote::KeyNetwork("\\\\srv\\share\\id".into())]
    );
    assert_eq!(
        items[1].notes,
        [ImportNote::KeyUnchecked("keys\\id".into())]
    );
    // The key is entered as with a missing file.
    assert_eq!(
        ssh_entry(&items[0]).identity_file.as_deref(),
        Some("\\\\srv\\share\\id")
    );
    assert_eq!(
        items[2].notes,
        [ImportNote::KeyNetwork("\\\\srv\\s\\k.ppk".into())]
    );
    for n in [&items[0].notes[0], &items[1].notes[0]] {
        assert!(!n.text().resolve_in(tangram_i18n::Lang::De).is_empty());
    }
}
