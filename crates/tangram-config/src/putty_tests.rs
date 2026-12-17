//! Tests of the PuTTY and SuperPuTTY readers with made-up sessions only (hosts `*.example.test`). The registry
//! test writes below a key of its own (`HKCU\Software\TangramTest\…`), never below `SimonTatham`.

use super::*;
use crate::mobaxterm::{ImportStatus, KeyState, plan};
use crate::paths::testutil::TempDir;

fn raw(name: &str, values: &[(&str, &str)]) -> PuttyRaw {
    PuttyRaw {
        name: name.to_owned(),
        values: values
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    }
}

#[test]
fn session_names_are_decoded() {
    assert_eq!(decode_session_name("Web%20Server"), "Web Server");
    assert_eq!(decode_session_name("M%C3%BCller%2A"), "Müller*");
    // An older PuTTY writes the bytes of the ANSI code page.
    assert_eq!(decode_session_name("M%FCller"), "Müller");
    assert_eq!(decode_session_name("100%25"), "100%");
    // Not an escape: stays.
    assert_eq!(decode_session_name("a%2"), "a%2");
    assert_eq!(decode_session_name("a%zz"), "a%zz");
    assert_eq!(decode_session_name("Default%20Settings"), DEFAULT_SETTINGS);
}

#[test]
fn a_putty_session_gives_host_user_port_and_key() {
    let s = putty_session(&raw(
        "web",
        &[
            ("HostName", "admin@web.example.test"),
            ("PortNumber", "2222"),
            ("UserName", "other"),
            ("Protocol", "ssh"),
            ("PublicKeyFile", r"C:\Keys\web.ppk"),
        ],
    ));
    assert_eq!(s.name, "web");
    assert_eq!(s.kind, Some(MxKind::Ssh));
    // The user in the host name wins, like in PuTTY.
    assert_eq!(
        (s.user.as_str(), s.host.as_str()),
        ("admin", "web.example.test")
    );
    assert_eq!(s.port, "2222");
    assert_eq!(s.key, r"C:\Keys\web.ppk");
    assert!(s.notes.is_empty() && s.proxy.is_empty() && s.start_command.is_empty());
}

#[test]
fn missing_values_and_other_protocols() {
    // No protocol: SSH (PuTTY's default); no user, no port.
    let s = putty_session(&raw("bare", &[("HostName", "bare.example.test")]));
    assert_eq!(s.kind, Some(MxKind::Ssh));
    assert!(s.user.is_empty() && s.port.is_empty() && s.key.is_empty());
    let s = putty_session(&raw(
        "t",
        &[("HostName", "t.example.test"), ("Protocol", "telnet")],
    ));
    assert_eq!(s.kind, Some(MxKind::Other("telnet".into())));
    // Nothing at all.
    let s = putty_session(&raw("empty", &[]));
    assert!(s.host.is_empty());
}

#[test]
fn proxy_command_and_forwardings_become_notes() {
    let s = putty_session(&raw(
        "p",
        &[
            ("HostName", "p.example.test"),
            ("ProxyMethod", "2"),
            ("RemoteCommand", "top"),
            ("PortForwardings", "L8080=localhost:80"),
        ],
    ));
    let items = plan(&MxFile { sessions: vec![s] }, &[], &|_| KeyState::Present);
    let notes = &items[0].notes;
    assert!(notes.contains(&ImportNote::Proxy));
    assert!(notes.contains(&ImportNote::StartCommand));
    assert!(notes.contains(&ImportNote::PortForwarding));
    assert_eq!(items[0].status, ImportStatus::WithNotes);
    // ProxyMethod 0: none.
    let s = putty_session(&raw("q", &[("HostName", "q"), ("ProxyMethod", "0")]));
    assert!(s.proxy.is_empty());
}

#[test]
fn default_settings_are_not_listed() {
    let list = putty_list(&[
        raw(DEFAULT_SETTINGS, &[("UserName", "root")]),
        raw("a", &[("HostName", "a.example.test")]),
    ]);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "putty:a");
    assert_eq!(list[0].source, ForeignSource::Putty);
}

#[test]
fn unix_session_files_keep_only_the_known_values() {
    let v = parse_putty_file(
        "HostName=u.example.test\nPortNumber=22\nProxyPassword=not-for-us\nUserName=jörg\nTerminalType=xterm\n",
    );
    assert_eq!(
        v.get("HostName").map(String::as_str),
        Some("u.example.test")
    );
    assert_eq!(v.get("UserName").map(String::as_str), Some("jörg"));
    assert!(!v.contains_key("ProxyPassword") && !v.contains_key("TerminalType"));
}

#[test]
fn unix_session_folder_is_read() {
    let dir = TempDir::new("putty-dir");
    std::fs::write(
        dir.0.join("Web%20Server"),
        "HostName=w.example.test\nPortNumber=2200\n",
    )
    .unwrap();
    std::fs::write(dir.0.join("Default%20Settings"), "UserName=me\n").unwrap();
    let raws = read_putty_dir(&dir.0).unwrap();
    assert_eq!(raws.len(), 2);
    let list = putty_list(&raws);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name(), "Web Server");
    assert_eq!(list[0].session.port, "2200");
    assert!(read_putty_dir(&dir.0.join("missing")).is_none());
}

#[cfg(windows)]
#[test]
fn registry_sessions_are_read_below_a_test_key() {
    use crate::registry::testkey::TestKey;
    let key = TestKey::new("putty-read");
    let sessions = format!(r"{}\Sessions", key.path);
    key.set_string(r"Sessions\Web%20Server", "HostName", "root@w.example.test");
    key.set_dword(r"Sessions\Web%20Server", "PortNumber", 2022);
    key.set_string(r"Sessions\Web%20Server", "Protocol", "ssh");
    key.set_string(r"Sessions\Web%20Server", "ProxyPassword", "not-for-us");
    key.set_string(r"Sessions\M%FCller", "HostName", "m.example.test");
    key.set_string(r"Sessions\Default%20Settings", "UserName", "me");
    let raws = read_putty_key(&sessions).unwrap();
    assert_eq!(raws.len(), 3);
    let web = raws.iter().find(|r| r.name == "Web Server").unwrap();
    assert_eq!(
        web.values.get("PortNumber").map(String::as_str),
        Some("2022")
    );
    assert!(!web.values.contains_key("ProxyPassword"));
    assert!(raws.iter().any(|r| r.name == "Müller"));
    let list = putty_list(&raws);
    assert_eq!(list.len(), 2);
    assert!(read_putty_key(&format!(r"{}\Nope", key.path)).is_none());
}

const SP: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- made up -->
<ArrayOfSessionData xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <SessionData SessionId="Kunde A/Produktion/web &amp; db" SessionName="web &amp; db" ImageKey="computer" Host="web.example.test" Port="22" Proto="SSH" PuttySession="Default Settings" Username="jörg" ExtraArgs="" SPSLFileName="" RemotePath="" LocalPath="" />
  <SessionData SessionId="Labor/key" SessionName="key" Host="key.example.test" Port="0" Proto="SSH" PuttySession="withkey" Username="" ExtraArgs="-pw geheim123 -C" />
  <SessionData SessionId="secret" SessionName="secret" Host="s.example.test" Port="22" Proto="SSH" PuttySession="" Username="u" ExtraArgs="-pw &quot;two words&quot;" />
  <SessionData SessionId="tel" SessionName="tel" Host="t.example.test" Port="23" Proto="Telnet" PuttySession="" Username="" ExtraArgs="" />
  <SessionData SessionId="desk" SessionName="desk" Host="d.example.test" Port="3390" Proto="RDP" Username="DOM\anna" />
</ArrayOfSessionData>
"#;

#[test]
fn superputty_sessions_are_parsed() {
    let list = parse_superputty(SP).unwrap();
    assert_eq!(list.len(), 5);
    assert_eq!(list[0].id, "Kunde A/Produktion/web & db");
    assert_eq!(list[0].name, "web & db");
    assert_eq!(list[0].user, "jörg");
    assert!(!list[0].password_arg && !list[0].extra_args);
    assert!(list[1].password_arg && list[1].extra_args);
    assert!(list[2].password_arg);
    // Never kept: the password is nowhere in what was read.
    let all = format!("{list:?}");
    assert!(!all.contains("geheim123") && !all.contains("two words"));
}

#[test]
fn superputty_takes_what_it_lacks_from_the_putty_session() {
    let putty = vec![
        raw(DEFAULT_SETTINGS, &[("UserName", "defuser")]),
        raw(
            "withkey",
            &[
                ("UserName", "keyuser"),
                ("PortNumber", "2200"),
                ("PublicKeyFile", r"C:\Keys\k.ppk"),
                ("RemoteCommand", "htop"),
            ],
        ),
    ];
    let list = superputty_list(&parse_superputty(SP).unwrap(), &putty);
    let web = &list[0];
    assert_eq!(web.id, "superputty:Kunde A/Produktion/web & db");
    assert_eq!(web.session.folder, ["Kunde A", "Produktion"]);
    assert_eq!(web.tags(), ["Kunde-A/Produktion"]);
    assert_eq!(web.session.user, "jörg");
    let key = &list[1];
    assert_eq!(key.session.user, "keyuser");
    assert_eq!(key.session.port, "2200");
    assert_eq!(key.session.key, r"C:\Keys\k.ppk");
    assert_eq!(key.session.start_command, "htop");
    assert_eq!(
        key.session.notes,
        [ImportNote::PasswordArgument, ImportNote::ExtraArguments]
    );
    // No PuTTY session named: "Default Settings" fills the gaps (here the user is set already).
    assert_eq!(list[2].session.user, "u");
    assert_eq!(list[2].session.notes, [ImportNote::PasswordArgument]);
    assert_eq!(list[3].session.kind, Some(MxKind::Other("Telnet".into())));
    assert_eq!(list[4].session.kind, Some(MxKind::Rdp));

    // Through the import: nothing of the password, SSH and RDP taken over, Telnet not.
    let file = MxFile {
        sessions: list.iter().map(|s| s.session.clone()).collect(),
    };
    let items = plan(&file, &[], &|_| KeyState::Present);
    assert!(matches!(items[3].status, ImportStatus::Unusable(_)));
    assert!(items[4].entry.as_ref().is_some_and(|e| e.is_rdp()));
    assert!(!format!("{items:?}").contains("geheim"));
}

#[test]
fn broken_superputty_files_are_refused() {
    let cases = [
        "<ArrayOfSessionData><SessionData Host=\"a\" />",
        "<ArrayOfSessionData><SessionData Host=\"a />\n</ArrayOfSessionData>",
        "<ArrayOfSessionData><!-- open\n</ArrayOfSessionData>",
        "<ArrayOfSessionData><SessionData Host=a /></ArrayOfSessionData>",
        "<ArrayOfSessionData><SessionData",
    ];
    for c in cases {
        assert_eq!(parse_superputty(c), Err(ForeignProblem::Broken), "{c}");
    }
    assert_eq!(parse_superputty(""), Err(ForeignProblem::NotSessions));
    assert_eq!(
        parse_superputty("<settings><a/></settings>"),
        Err(ForeignProblem::NotSessions)
    );
    assert_eq!(parse_superputty("<ArrayOfSessionData />"), Ok(Vec::new()));
}

#[test]
fn many_superputty_sessions() {
    let mut xml = String::from("<ArrayOfSessionData>\n");
    for i in 0..5_000 {
        xml.push_str(&format!(
            "<SessionData SessionId=\"F{}/s{i}\" SessionName=\"s{i}\" Host=\"h{i}.example.test\" Port=\"22\" Proto=\"SSH\" Username=\"u\" />\n",
            i % 7
        ));
    }
    xml.push_str("</ArrayOfSessionData>");
    let t = std::time::Instant::now();
    let list = superputty_list(&parse_superputty(&xml).unwrap(), &[]);
    assert_eq!(list.len(), 5_000);
    assert_eq!(list[4_999].id, "superputty:F1/s4999");
    assert!(t.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn xml_bytes_with_byte_order_marks() {
    let text = "<ArrayOfSessionData><SessionData SessionName=\"ä\" /></ArrayOfSessionData>";
    let mut le = vec![0xFF, 0xFE];
    le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(decode_xml_bytes(&le), text);
    let mut be = vec![0xFE, 0xFF];
    be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    assert_eq!(decode_xml_bytes(&be), text);
    let mut utf8 = vec![0xEF, 0xBB, 0xBF];
    utf8.extend(text.as_bytes());
    assert_eq!(decode_xml_bytes(&utf8), text);
}

#[test]
fn settings_folder_of_superputty_user_config() {
    let cfg = r#"<?xml version="1.0" encoding="utf-8"?>
<configuration><userSettings><SuperPutty.Properties.Settings>
  <setting name="PuttyExe" serializeAs="String"><value>C:\putty.exe</value></setting>
  <setting name="SettingsFolder" serializeAs="String">
    <value>D:\Tools &amp; Co\SuperPuTTY</value>
  </setting>
</SuperPutty.Properties.Settings></userSettings></configuration>"#;
    assert_eq!(
        superputty_settings_folder(cfg).as_deref(),
        Some(r"D:\Tools & Co\SuperPuTTY")
    );
    assert_eq!(
        superputty_settings_folder(
            r#"<setting name="SettingsFolder" serializeAs="String"><value /></setting><setting name="X"><value>Y</value></setting>"#
        ),
        None
    );
}

#[test]
fn superputty_file_is_found_and_network_folders_are_left_alone() {
    let dir = TempDir::new("sp-find");
    let docs = dir.0.join("docs");
    std::fs::create_dir_all(docs.join("SuperPuTTY")).unwrap();
    std::fs::write(docs.join("SuperPuTTY").join(SESSIONS_FILE), SP).unwrap();
    let own = dir.0.join("own");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("mine.xml"), SP).unwrap();
    let lad = dir.0.join("lad");
    std::fs::create_dir_all(&lad).unwrap();
    let places = SuperPuttyPlaces {
        setting: String::new(),
        local_app_data: Some(lad.clone()),
        documents: Some(docs.clone()),
    };
    let none = |_: &Path| false;
    assert_eq!(
        find_superputty(&places, &none),
        Some(docs.join("SuperPuTTY").join(SESSIONS_FILE))
    );
    // Documents on another computer: not touched.
    assert_eq!(find_superputty(&places, &|_| true), None);
    // The user's own setting wins, also as a file and on a "network" path.
    let set = SuperPuttyPlaces {
        setting: own.join("mine.xml").display().to_string(),
        ..places.clone()
    };
    assert_eq!(find_superputty(&set, &|_| true), Some(own.join("mine.xml")));
    // SuperPuTTY's own setting names another folder.
    let elsewhere = dir.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join(SESSIONS_FILE), SP).unwrap();
    let cfg_dir = lad
        .join("Jim_Radford")
        .join("SuperPutty.exe_Url_x")
        .join("1.5.0.0");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("user.config"),
        format!(
            "<setting name=\"SettingsFolder\"><value>{}</value></setting>",
            elsewhere.display()
        ),
    )
    .unwrap();
    assert_eq!(
        find_superputty(&places, &none),
        Some(elsewhere.join(SESSIONS_FILE))
    );
    // Nothing there: nothing found.
    let empty = SuperPuttyPlaces {
        setting: String::new(),
        local_app_data: None,
        documents: Some(dir.0.join("nothing")),
    };
    assert_eq!(find_superputty(&empty, &none), None);
}

/// A link to a folder: a junction on Windows (needs no administrator rights), a symbolic link elsewhere.
/// `false`: could not be made here.
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

#[test]
fn links_below_local_app_data_are_never_followed() {
    let dir = TempDir::new("putty-links");
    let lad = dir.0.join("lad");
    // The real place, then the same folders reached through links on each level.
    let real = dir.0.join("elsewhere");
    let cfg = real
        .join("Jim_Radford")
        .join("SuperPutty.exe_Url_x")
        .join("1.5.0.0");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("user.config"), "<x/>").unwrap();
    std::fs::create_dir_all(lad.join("Plain").join("SuperPutty_b")).unwrap();
    let links = [
        (real.clone(), lad.join("Company-link")),
        (
            real.join("Jim_Radford").join("SuperPutty.exe_Url_x"),
            lad.join("Plain").join("SuperPutty_a"),
        ),
        (
            cfg.clone(),
            lad.join("Plain").join("SuperPutty_b").join("1.0"),
        ),
    ];
    for (target, link) in &links {
        if !link_dir(target, link) {
            eprintln!("no link possible here, skipped");
            return;
        }
    }
    assert!(lad.join("Company-link").join("Jim_Radford").exists());
    assert_eq!(superputty_user_configs(&lad), Vec::<PathBuf>::new());
    // A plain folder with the file is found.
    let plain = lad.join("Plain").join("SuperPutty_c").join("2.0");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("user.config"), "<x/>").unwrap();
    assert_eq!(superputty_user_configs(&lad), [plain.join("user.config")]);
}

#[test]
fn display_names_of_ids() {
    assert_eq!(display_name("putty:Web Server"), "Web Server");
    assert_eq!(display_name("superputty:A/B/web"), "web");
    assert_eq!(display_name("web"), "web");
    assert!(is_foreign_id("putty:x") && !is_foreign_id("x"));
}
