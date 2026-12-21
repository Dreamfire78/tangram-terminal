//! Store tests (temporary folders only).

use crate::*;
use std::fs;
use tangram_layout::{BlockId, BlockSpec, Direction, Session, Source};
use tangram_testutil::TestDir;

fn sample() -> Session {
    let mut s = Session::new();
    let w = s.new_window(Some("one"), BlockSpec::terminal("pwsh"));
    s.split_block(w.block, Direction::Right, BlockSpec::terminal("cmd"))
        .unwrap();
    s.add_tab(w.window, Some("two"), BlockSpec::terminal("pwsh"), false)
        .unwrap();
    s
}

#[test]
fn fresh_folder_gives_empty_session() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path().join("sub")).unwrap();
    let out = store.load_session().unwrap();
    assert_eq!(out.source, LoadSource::Fresh);
    assert!(out.session.windows.is_empty());
    assert!(out.notices.is_empty() && out.broken_file.is_none());
}

#[test]
fn roundtrip_and_backup() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let a = sample();
    store.save_session(&a).unwrap();
    assert!(!dir.path().join("session.json.bak").exists());
    let mut b = a.clone();
    b.new_window(None, BlockSpec::terminal("cmd"));
    store.save_session(&b).unwrap();

    let out = store.load_session().unwrap();
    assert_eq!(out.source, LoadSource::Main);
    assert_eq!(out.session, b);
    assert!(out.repairs.is_empty() && out.notices.is_empty());
    let bak: Session =
        serde_json::from_slice(&fs::read(dir.path().join("session.json.bak")).unwrap()).unwrap();
    assert_eq!(bak, a);
}

#[test]
fn broken_main_falls_back_to_backup() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let a = sample();
    store.save_session(&a).unwrap();
    store.save_session(&a).unwrap(); // creates .bak
    fs::write(dir.path().join("session.json"), b"{ not json").unwrap();

    let out = store.load_session().unwrap();
    assert_eq!(out.source, LoadSource::Backup);
    assert_eq!(out.session, a);
    let broken = out.broken_file.unwrap();
    assert_eq!(fs::read(&broken).unwrap(), b"{ not json");
    assert!(!dir.path().join("session.json").exists());
    assert!(!out.notices.is_empty());
}

#[test]
fn broken_main_and_backup_give_empty_session_and_keep_files() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    fs::write(dir.path().join("session.json"), b"garbage").unwrap();
    fs::write(dir.path().join("session.json.bak"), b"also garbage").unwrap();

    let out = store.load_session().unwrap();
    assert_eq!(out.source, LoadSource::Empty);
    assert!(out.session.windows.is_empty());
    let broken: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".broken-"))
        .collect();
    assert_eq!(broken.len(), 2);
    assert!(out.notices.contains(&StateNotice::NothingRestorable));
}

#[test]
fn broken_main_does_not_replace_good_backup_on_save() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let a = sample();
    store.save_session(&a).unwrap();
    store.save_session(&a).unwrap();
    fs::write(dir.path().join("session.json"), b"broken").unwrap();
    store.save_session(&Session::new()).unwrap();
    let bak: Session =
        serde_json::from_slice(&fs::read(dir.path().join("session.json.bak")).unwrap()).unwrap();
    assert_eq!(bak, a);
}

#[test]
fn detached_window_roundtrip_keeps_bounds_and_origin() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let mut s = sample();
    let origin = s.windows[0].tabs[0].id;
    let block = s.windows[0].tabs[0].blocks()[1];
    let nw = s.detach_block(block).unwrap();
    s.window_mut(nw.window).unwrap().bounds = Some(tangram_layout::WindowBounds {
        x: 120.0,
        y: 80.0,
        width: 640.0,
        height: 400.0,
        scale: 1.5,
        maximized: false,
    });
    store.save_session(&s).unwrap();

    let out = store.load_session().unwrap();
    assert!(out.repairs.is_empty() && out.notices.is_empty());
    assert_eq!(out.session, s);
    let w = out.session.window(nw.window).unwrap();
    assert_eq!(w.detached.and_then(|d| d.origin), Some(origin));
    assert_eq!(w.bounds.map(|b| (b.x, b.width)), Some((120.0, 640.0)));
    assert_eq!(out.session.detached_window_of(block), Some(nw.window));
}

#[test]
fn directory_blocks_roundtrip_also_detached() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let mut s = sample();
    let first = s.windows[0].tabs[0].blocks()[0];
    let spec = BlockSpec::Directory {
        path: "C:\\Users\\x".into(),
        sort: tangram_layout::DirSort::Modified,
        descending: true,
        show_hidden: true,
        source: tangram_layout::Source::Local,
        zoom_percent: 120,
    };
    let d = s.split_block(first, Direction::Down, spec.clone()).unwrap();
    let nw = s.detach_block(d).unwrap();
    store.save_session(&s).unwrap();

    let out = store.load_session().unwrap();
    assert!(out.repairs.is_empty() && out.notices.is_empty());
    assert_eq!(out.session, s);
    assert_eq!(out.session.spec(d), Some(&spec));
    assert_eq!(out.session.detached_window_of(d), Some(nw.window));
}

#[test]
fn view_sources_roundtrip_and_foreign_ones_stay_unavailable() {
    // Local blocks write no source; a source this version cannot provide (e.g. from a
    // newer version) loads as unavailable, never as local, and survives saving again.
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let mut s = sample();
    let first = s.windows[0].tabs[0].blocks()[0];
    let local = s
        .split_block(first, Direction::Down, BlockSpec::system())
        .unwrap();
    let foreign = s
        .split_block(first, Direction::Right, BlockSpec::directory("/srv"))
        .unwrap();
    store.save_session(&s).unwrap();
    let path = dir.path().join("session.json");
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("\"source\""), "local is not written");
    // As a newer version would write it.
    let newer = text.replace(
        "\"path\": \"/srv\"",
        "\"path\": \"/srv\",\n\"source\": {\"kind\": \"rdp\", \"host\": \"web\"}",
    );
    assert_ne!(newer, text);
    fs::write(&path, newer).unwrap();
    let out = store.load_session().unwrap();
    assert!(out.repairs.is_empty() && out.notices.is_empty());
    assert_eq!(out.session.spec(local), Some(&BlockSpec::system()));
    let Some(Source::Unavailable(kept)) = out.session.spec(foreign).and_then(BlockSpec::source)
    else {
        panic!("{:?}", out.session.spec(foreign));
    };
    assert_eq!(kept.json(), Some(r#"{"host":"web","kind":"rdp"}"#));
    let loaded = out.session.spec(foreign).cloned();
    // Saving keeps the original value: the newer version still finds it.
    store.save_session(&out.session).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"kind\": \"rdp\""), "{text}");
    assert!(!text.contains("unavailable"), "{text}");
    let again = store.load_session().unwrap();
    assert_eq!(again.session.spec(foreign).cloned(), loaded);
}

#[test]
fn remote_sources_roundtrip() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let mut s = sample();
    let first = s.windows[0].tabs[0].blocks()[0];
    let web = Source::remote("web");
    let remote = s
        .split_block(
            first,
            Direction::Right,
            BlockSpec::directory("/srv").with_source(web.clone()),
        )
        .unwrap();
    store.save_session(&s).unwrap();
    let text = fs::read_to_string(dir.path().join("session.json")).unwrap();
    assert!(text.contains("\"connection\": \"web\""), "{text}");
    let out = store.load_session().unwrap();
    assert_eq!(
        out.session.spec(remote).and_then(BlockSpec::source),
        Some(&web)
    );
    // Without a switch of the user nothing new is written (older versions read it as before).
    assert!(!text.contains("run_as"), "{text}");

    // As another user: written, loaded back, and never a password.
    let root = web.clone().with_run_as(Some(tangram_layout::RunAs::new(
        "root",
        tangram_layout::Via::Sudo,
    )));
    let mut s = out.session;
    *s.spec_mut(remote).unwrap() = BlockSpec::processes().with_source(root.clone());
    store.save_session(&s).unwrap();
    let text = fs::read_to_string(dir.path().join("session.json")).unwrap();
    assert!(text.contains("\"run_as\""), "{text}");
    assert!(!text.to_lowercase().contains("password"), "{text}");
    let out = store.load_session().unwrap();
    assert_eq!(
        out.session.spec(remote).and_then(BlockSpec::source),
        Some(&root)
    );
}

#[test]
fn session_of_an_older_version_still_loads() {
    // Written before directory blocks existed: the terminal loads as before.
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let mut s = sample();
    store.save_session(&s).unwrap();
    let old = fs::read_to_string(dir.path().join("session.json")).unwrap();
    assert!(!old.contains("directory"));
    let out = store.load_session().unwrap();
    assert_eq!(out.session, s);
    // A newer kind this version does not know loads as unknown, not as an error.
    let first = s.windows[0].tabs[0].blocks()[0];
    *s.spec_mut(first).unwrap() = BlockSpec::directory("/x");
    store.save_session(&s).unwrap();
    let text = fs::read_to_string(dir.path().join("session.json"))
        .unwrap()
        .replace("\"directory\"", "\"hologram\"");
    fs::write(dir.path().join("session.json"), text).unwrap();
    let out = store.load_session().unwrap();
    assert_eq!(out.session.spec(first), Some(&BlockSpec::Unknown));
}

#[test]
fn load_repairs_inconsistent_session() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    let s = sample();
    let mut v: serde_json::Value = serde_json::to_value(&s).unwrap();
    // Drop all specs: every block loses its spec and gets removed.
    v["blocks"] = serde_json::json!([]);
    fs::write(
        dir.path().join("session.json"),
        serde_json::to_vec(&v).unwrap(),
    )
    .unwrap();
    let out = store.load_session().unwrap();
    assert_eq!(out.source, LoadSource::Main);
    assert!(!out.repairs.is_empty());
    assert!(out.session.is_valid());
    assert!(
        out.notices
            .iter()
            .any(|n| matches!(n, StateNotice::Repaired(_)))
    );
}

#[test]
fn scrollback_roundtrip_and_limit() {
    let dir = TestDir::new("state");
    let mut store = StateStore::open(dir.path()).unwrap();
    assert_eq!(store.load_scrollback(BlockId(7)), None);
    store.save_scrollback(BlockId(7), "hello\nwörld\n").unwrap();
    assert_eq!(
        store.load_scrollback(BlockId(7)).as_deref(),
        Some("hello\nwörld\n")
    );
    store.set_scrollback_limit(12);
    store
        .save_scrollback(BlockId(8), "first\nsecond\nthird\n")
        .unwrap();
    assert_eq!(
        store.load_scrollback(BlockId(8)).as_deref(),
        Some("third\n")
    );
}

#[test]
fn prune_removes_only_unlisted_blocks() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    for i in 1..=3 {
        store.save_scrollback(BlockId(i), "x").unwrap();
    }
    fs::write(dir.path().join("scrollback").join("notes.txt"), b"mine").unwrap();
    fs::write(dir.path().join("scrollback").join("9.txt.tmp"), b"half").unwrap();
    assert_eq!(store.prune(&[BlockId(2)]).unwrap(), 3);
    assert_eq!(store.load_scrollback(BlockId(1)), None);
    assert!(store.load_scrollback(BlockId(2)).is_some());
    assert_eq!(store.load_scrollback(BlockId(3)), None);
    assert!(dir.path().join("scrollback").join("notes.txt").exists());
}

#[test]
fn prune_removes_temporary_files_a_crash_left() {
    let dir = TestDir::new("state");
    let store = StateStore::open(dir.path()).unwrap();
    store.save_scrollback(BlockId(1), "x").unwrap();
    let sb = dir.path().join("scrollback");
    fs::write(sb.join(".1.txt.0123456789abcdef.tangram-tmp"), b"half").unwrap();
    assert_eq!(store.prune(&[BlockId(1)]).unwrap(), 1);
    assert_eq!(tangram_testutil::entries(&sb), ["1.txt"]);
}

/// Linux: scrollback (everything that was in a terminal) and the session are only for the user; the folders the
/// store creates are 0700.
#[cfg(unix)]
#[test]
fn state_files_and_folders_are_only_for_the_user() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dir = TestDir::new("state");
    let root = dir.path().join("state");
    let store = StateStore::open(&root).unwrap();
    store.save_scrollback(BlockId(1), "secret").unwrap();
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&root.join("scrollback")), 0o700);
    assert_eq!(mode(&root.join("scrollback").join("1.txt")), 0o600);
}

#[test]
fn second_instance_is_read_only() {
    let dir = TestDir::new("state");
    let first = StateStore::open(dir.path()).unwrap();
    assert!(first.is_writable());
    assert!(dir.path().join("session.lock").exists());
    let second = StateStore::open(dir.path()).unwrap();
    assert!(!second.is_writable());
    assert_eq!(second.in_use_by(), Some(std::process::id()));
    assert!(matches!(
        second.in_use_notice(),
        Some(StateNotice::InUse { .. })
    ));
    assert!(matches!(
        second.save_session(&Session::new()),
        Err(StateError::InUse)
    ));
    assert!(matches!(second.prune(&[]), Err(StateError::InUse)));
    // reading still works
    first.save_session(&sample()).unwrap();
    assert_eq!(second.load_session().unwrap().source, LoadSource::Main);
    drop(second);
    assert!(dir.path().join("session.lock").exists());
    drop(first);
    assert!(!dir.path().join("session.lock").exists());
    assert!(StateStore::open(dir.path()).unwrap().is_writable());
}

#[test]
fn stale_lock_is_taken_over() {
    let dir = TestDir::new("state");
    fs::write(dir.path().join("session.lock"), b"4000000001").unwrap();
    let store = StateStore::open(dir.path()).unwrap();
    assert!(store.is_writable());
    assert_eq!(store.in_use_by(), None);
    let pid = fs::read_to_string(dir.path().join("session.lock")).unwrap();
    assert_eq!(pid.trim(), std::process::id().to_string());
}

#[test]
fn garbage_lock_is_taken_over() {
    let dir = TestDir::new("state");
    fs::write(dir.path().join("session.lock"), b"").unwrap();
    assert!(StateStore::open(dir.path()).unwrap().is_writable());
}

#[test]
fn old_lock_file_of_a_reused_process_id_is_taken_over() {
    // A hard-killed instance left its id behind and Windows gave the id to another process:
    // nobody holds the file, so the lock must not count as taken.
    let dir = TestDir::new("state");
    fs::write(
        dir.path().join("session.lock"),
        std::process::id().to_string(),
    )
    .unwrap();
    let store = StateStore::open(dir.path()).unwrap();
    assert!(store.is_writable());
    assert_eq!(store.in_use_by(), None);
}

#[test]
fn held_lock_falls_with_the_holder() {
    let dir = TestDir::new("state");
    let first = StateStore::open(dir.path()).unwrap();
    let second = StateStore::open(dir.path()).unwrap();
    assert_eq!(second.in_use_by(), Some(std::process::id()));
    drop(second);
    // the lock file stays while the holder lives
    assert!(dir.path().join("session.lock").exists());
    drop(first);
    assert!(StateStore::open(dir.path()).unwrap().is_writable());
}
