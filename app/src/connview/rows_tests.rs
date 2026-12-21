use super::*;
use crate::connview::test_support::*;
use tangram_i18n::Lang;
use tangram_ssh::DisconnectReason;
#[test]
fn chips_name_the_source() {
    assert_eq!(chip_text(ConnectionSource::SshConfig).de(), "ssh/config");
    assert_eq!(chip_text(ConnectionSource::Own).de(), "connections.toml");
    assert_eq!(
        chip_text(ConnectionSource::SshConfigWithOverrides).de(),
        "ssh/config + connections.toml"
    );
    assert_eq!(chip_text(ConnectionSource::Wsl).de(), "WSL");
    assert_eq!(chip_text(ConnectionSource::Local).de(), "Lokal");
    // The list takes the source from the connections: web only in ssh_config, db in both,
    // build only own.
    let c = connections();
    let it = items(&c);
    let chip = |n: &str| {
        chip_text(
            it.iter()
                .find(|i| i.entry.name == n)
                .map(|i| i.entry.source)
                .unwrap(),
        )
    };
    assert_eq!(chip("web").de(), "ssh/config");
    assert_eq!(chip("db").de(), "ssh/config + connections.toml");
    assert_eq!(chip("build").de(), "connections.toml");
    assert_eq!(chip("Ubuntu").de(), "WSL");
}

#[test]
fn details_and_filter() {
    let c = connections();
    let it = items(&c);
    let detail = |n: &str| {
        it.iter()
            .find(|i| i.entry.name == n)
            .unwrap()
            .detail
            .clone()
    };
    assert_eq!(detail("web").de(), "bob@web.example.org:2200");
    assert_eq!(detail("pc01").de(), "RDP · FIRMA\\ich@pc01.example.org");
    let names = |f: &str| -> Vec<String> {
        filter_manage(&it, f)
            .into_iter()
            .map(|i| it[i].entry.name.clone())
            .collect()
    };
    assert_eq!(names("").len(), it.len());
    // The filter matches the texts as shown: the search follows the language.
    tangram_i18n::with_language(Lang::De, || {
        assert_eq!(names("ssh/config + connections.toml"), ["db"]);
        assert_eq!(names("ssh/config web"), ["web"]);
        assert_eq!(names("WSL"), ["Ubuntu"]);
        assert!(names("gibtesnicht").is_empty());
    });
    tangram_i18n::with_language(Lang::En, || {
        assert_eq!(names("ssh/config + connections.toml"), ["db"]);
        assert!(names("eigen").is_empty());
        assert!(names("own").is_empty());
    });
}

#[test]
fn open_rows_show_state_and_blocks() {
    let mut states = BTreeMap::new();
    states.insert(key("a", 22), ConnState::Connected);
    states.insert(key("b", 22), ConnState::Connecting);
    states.insert(
        key("c", 22),
        ConnState::Disconnected(DisconnectReason::ByUser),
    );
    states.insert(
        key("d", 22),
        ConnState::Disconnected(DisconnectReason::ByUser),
    );
    let info = |n: &str, blocks| SshInfo {
        name: n.into(),
        blocks,
        ended: 0,
    };
    let mut blocks = BTreeMap::new();
    blocks.insert(key("a", 22), info("a", 2));
    // c ended but still has a block; d ended without blocks (not shown).
    blocks.insert(key("c", 22), info("c", 1));
    // e: a block that never got a state.
    blocks.insert(key("e", 22), info("e", 1));
    let mut since = BTreeMap::new();
    let t = Instant::now();
    since.insert(key("a", 22), t);
    since.insert(key("c", 22), t);
    let mut wsl = BTreeMap::new();
    wsl.insert("Ubuntu".to_owned(), (2, 1));
    wsl.insert("Old".to_owned(), (1, 0));
    wsl.insert("None".to_owned(), (0, 0));
    let rows = open_rows(&states, &since, &blocks, &wsl);
    let by = |n: &str| rows.iter().find(|r| r.title == n).unwrap();
    assert_eq!(rows.len(), 6, "{rows:?}");
    assert_eq!(by("a").link, Link::Up);
    assert_eq!(by("a").blocks, 2);
    assert_eq!(by("a").since, Some(t));
    assert!(by("a").live);
    assert_eq!(by("a").status.de(), "Verbunden");
    // b is only known to the manager: its name comes from the key.
    assert_eq!(by("b").link, Link::Busy);
    assert_eq!(by("b").blocks, 0);
    assert_eq!(by("c").link, Link::Down);
    // The block of the ended connection is not counted as open.
    assert_eq!((by("c").blocks, by("c").ended), (0, 1));
    assert!(!by("c").live);
    assert_eq!(by("c").since, None, "no duration for an ended connection");
    assert!(by("c").status.de().starts_with("Getrennt"));
    assert_eq!(by("e").status.de(), "Noch nicht verbunden");
    assert!(rows.iter().all(|r| r.title != "d" && r.title != "None"));
    assert!(by("Ubuntu").live);
    assert!(!by("Old").live);
    assert_eq!(by("Old").status.de(), "Beendet");
}

#[test]
fn target_names_and_durations() {
    assert_eq!(ssh_target_name(&key("web", 22)), "web");
    let typed = ConnectionKey::new("10.0.0.5", "alice", "10.0.0.5", 2222);
    assert_eq!(ssh_target_name(&typed), "alice@10.0.0.5:2222");
    let v6 = ConnectionKey::new("::1", "alice", "::1", 22);
    assert_eq!(ssh_target_name(&v6), "alice@[::1]");
    assert_eq!(format_duration(Duration::from_secs(5)), "5 s");
    assert_eq!(format_duration(Duration::from_secs(200)), "3 min 20 s");
    assert_eq!(format_duration(Duration::from_secs(7500)), "2 h 05 min");
    assert_eq!(
        Target::Wsl("U".into()).choice(),
        Some(Choice::Wsl("U".into()))
    );
    // RDP is no choice of the picker; its block spec names the connection.
    let rdp = Target::Rdp("pc".into());
    assert_eq!(rdp.choice(), None);
    assert_eq!(
        rdp.spec(),
        tangram_layout::BlockSpec::Rdp {
            connection: "pc".into()
        }
    );
}

#[test]
fn rdp_rows_count_blocks_and_show_the_state() {
    let mut m = BTreeMap::new();
    let info = |up, busy, blocks| crate::rdp::RdpInfo {
        detail: "pc:3389".into(),
        blocks,
        up,
        busy,
    };
    m.insert("a".to_owned(), info(1, 0, 2));
    m.insert("b".to_owned(), info(0, 1, 1));
    m.insert("c".to_owned(), info(0, 0, 1));
    m.insert("d".to_owned(), info(0, 0, 0));
    let rows = rdp_rows(&m);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].target, Target::Rdp("a".into()));
    assert_eq!(rows[0].detail, "RDP · pc:3389");
    assert_eq!((rows[0].link, rows[0].live), (Link::Up, true));
    assert_eq!((rows[0].blocks, rows[0].ended), (1, 1));
    assert_eq!(
        (rows[1].link, rows[1].status.de().as_str()),
        (Link::Busy, "Verbindet …")
    );
    assert_eq!((rows[2].link, rows[2].live), (Link::Down, false));
    assert_eq!((rows[2].blocks, rows[2].ended), (0, 1));
}
