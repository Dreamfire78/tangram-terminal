use crate::layout::Direction;
use crate::place::BlockPlace;
use crate::spec::{BlockSpec, Connection, Source};
use crate::*;

fn term(connection: Connection) -> BlockSpec {
    let mut s = BlockSpec::terminal("pwsh");
    if let BlockSpec::Terminal { connection: c, .. } = &mut s {
        *c = connection;
    }
    s
}

fn local() -> BlockSpec {
    term(Connection::Local)
}

fn ssh(name: &str) -> BlockSpec {
    term(Connection::Ssh { name: name.into() })
}

fn wsl(distro: &str) -> BlockSpec {
    term(Connection::Wsl {
        distro: distro.into(),
    })
}

fn area() -> Size {
    Size::new(1200.0, 800.0)
}

fn names(s: &Session, w: WindowId) -> Vec<String> {
    s.window(w)
        .unwrap()
        .tabs
        .iter()
        .map(|t| t.name.clone())
        .collect()
}

fn blocks_of(s: &Session, t: TabId) -> Vec<BlockId> {
    s.tab(t).unwrap().blocks()
}

/// Window with tabs "A" (local, connections, ssh web) and "B" (remote directory on web, WSL Ubuntu,
/// local), and "Lokal" (local, not selected). Returns the session, window, tabs and blocks in order.
struct Mixed {
    s: Session,
    w: WindowId,
    a: TabId,
    b: TabId,
    other: TabId,
    /// a: local, connections, ssh; b: dir@web, wsl, local; other: local
    blocks: Vec<BlockId>,
}

fn mixed() -> Mixed {
    let mut s = Session::new();
    let nw = s.new_window(Some("A"), local());
    let conn = s
        .split_block(nw.block, Direction::Right, BlockSpec::connections())
        .unwrap();
    let web = s.split_block(conn, Direction::Down, ssh("web")).unwrap();
    let (b, dir) = s
        .add_tab(
            nw.window,
            Some("B"),
            BlockSpec::directory("/").with_source(Source::remote("web")),
            false,
        )
        .unwrap();
    let ubuntu = s.split_block(dir, Direction::Right, wsl("Ubuntu")).unwrap();
    let loc2 = s.split_block(ubuntu, Direction::Down, local()).unwrap();
    let (other, loc3) = s.add_tab(nw.window, Some("Lokal"), local(), false).unwrap();
    assert!(s.is_valid());
    Mixed {
        s,
        w: nw.window,
        a: nw.tab,
        b,
        other,
        blocks: vec![nw.block, conn, web, dir, ubuntu, loc2, loc3],
    }
}

#[test]
fn distribute_makes_one_tab_per_connection_in_place_of_the_first_tab() {
    let mut m = mixed();
    // The ssh block of tab A is focused (split focuses the new block); A is active.
    let focused = m.blocks[2];
    assert_eq!(m.s.tab(m.a).unwrap().focused, Some(focused));
    let before: Vec<BlockSpec> = m
        .blocks
        .iter()
        .map(|b| m.s.spec(*b).unwrap().clone())
        .collect();
    let r =
        m.s.distribute_blocks(m.w, &[m.b, m.a], "Lokal", area())
            .unwrap();
    assert!(m.s.is_valid(), "{:?}", m.s.validate());
    assert_eq!(names(&m.s, m.w), ["Lokal", "web", "Ubuntu", "Lokal"]);
    assert_eq!(r.tabs.len(), 3);
    assert_eq!(r.closed, vec![m.a, m.b]);
    assert!(r.docked.is_empty());
    let [loc, web, ubu] = [r.tabs[0], r.tabs[1], r.tabs[2]];
    let mut l = blocks_of(&m.s, loc);
    l.sort();
    let mut want = vec![m.blocks[0], m.blocks[1], m.blocks[5]];
    want.sort();
    assert_eq!(l, want, "local terminals and the connections block");
    let mut wb = blocks_of(&m.s, web);
    wb.sort();
    assert_eq!(wb, vec![m.blocks[2], m.blocks[3]]);
    assert_eq!(blocks_of(&m.s, ubu), vec![m.blocks[4]]);
    // The unselected tab of the same name is untouched; the old tabs are gone.
    assert_eq!(blocks_of(&m.s, m.other), vec![m.blocks[6]]);
    assert!(m.s.tab(m.a).is_none() && m.s.tab(m.b).is_none());
    // Nothing was closed: every block still has its spec.
    for (b, spec) in m.blocks.iter().zip(&before) {
        assert_eq!(m.s.spec(*b), Some(spec));
    }
    // The tab with the focused block is active, the block keeps the focus.
    let win = m.s.window(m.w).unwrap();
    assert_eq!(win.active_tab, Some(web));
    assert_eq!(m.s.tab(web).unwrap().focused, Some(focused));
    assert!(m.s.tab(web).unwrap().magnified.is_none());
}

#[test]
fn distribute_all_tabs_of_a_window_keeps_the_window() {
    let mut m = mixed();
    let all = [m.a, m.b, m.other];
    let r = m.s.distribute_blocks(m.w, &all, "Lokal", area()).unwrap();
    assert!(m.s.is_valid());
    assert_eq!(names(&m.s, m.w), ["Lokal", "web", "Ubuntu"]);
    assert_eq!(blocks_of(&m.s, r.tabs[0]).len(), 4);
    assert_eq!(m.s.blocks.len(), 7);
}

#[test]
fn a_tab_of_one_connection_becomes_a_new_tab_named_after_it() {
    let mut s = Session::new();
    let nw = s.new_window(Some("Server"), ssh("root@db"));
    let b2 = s
        .split_block(
            nw.block,
            Direction::Right,
            BlockSpec::system().with_source(Source::remote("root@db")),
        )
        .unwrap();
    let r = s
        .distribute_blocks(nw.window, &[nw.tab], "Lokal", area())
        .unwrap();
    assert!(s.is_valid());
    assert_eq!(names(&s, nw.window), ["root@db"]);
    assert_ne!(r.tabs[0], nw.tab);
    let mut got = blocks_of(&s, r.tabs[0]);
    got.sort();
    assert_eq!(got, vec![nw.block, b2]);
}

#[test]
fn two_users_on_one_host_and_wsl_case() {
    let mut s = Session::new();
    let nw = s.new_window(None, ssh("peter@host"));
    let b = s
        .split_block(nw.block, Direction::Right, ssh("root@host"))
        .unwrap();
    let c = s.split_block(b, Direction::Down, wsl("Ubuntu")).unwrap();
    s.split_block(c, Direction::Down, wsl("ubuntu")).unwrap();
    s.distribute_blocks(nw.window, &[nw.tab], "Local", area())
        .unwrap();
    assert!(s.is_valid());
    assert_eq!(names(&s, nw.window), ["peter@host", "root@host", "Ubuntu"]);
}

#[test]
fn distributing_a_background_tab_keeps_the_active_tab() {
    let mut m = mixed();
    let r = m.s.distribute_blocks(m.w, &[m.b], "Lokal", area()).unwrap();
    assert!(m.s.is_valid());
    assert_eq!(names(&m.s, m.w), ["A", "Lokal", "web", "Ubuntu", "Lokal"]);
    assert_eq!(m.s.window(m.w).unwrap().active_tab, Some(m.a));
    assert_eq!(r.closed, vec![m.b]);
}

#[test]
fn settings_and_empty_tabs_in_the_selection() {
    let mut m = mixed();
    let (settings, _) = m.s.open_settings_tab(m.w, "Einstellungen").unwrap();
    let empty = m.s.add_empty_tab(m.w, Some("leer"), false).unwrap();
    // Only the settings tab and an empty tab: nothing to do.
    let r =
        m.s.distribute_blocks(m.w, &[settings, empty], "Lokal", area())
            .unwrap();
    assert!(r.is_empty());
    assert!(m.s.tab(empty).is_some());
    // With blocks: the settings tab stays, the empty tab is removed like the others.
    let r =
        m.s.distribute_blocks(m.w, &[settings, empty, m.b], "Lokal", area())
            .unwrap();
    assert!(m.s.is_valid());
    assert!(m.s.tab(settings).is_some());
    assert!(m.s.tab(empty).is_none());
    assert_eq!(r.closed, vec![m.b, empty]);
    // The settings tab was active: the first new tab becomes active.
    assert_eq!(m.s.window(m.w).unwrap().active_tab, Some(r.tabs[0]));
    // Merge ignores the settings tab: one block tab is not enough.
    let r = m.s.merge_tabs(m.w, &[settings, m.a], area()).unwrap();
    assert!(r.is_empty());
}

#[test]
fn merge_puts_everything_into_the_first_tab() {
    let mut m = mixed();
    m.s.window_mut(m.w)
        .unwrap()
        .set_tab_style(m.a, Some([1, 2, 3]), Some("star".into()))
        .unwrap();
    // The second tab is active with its WSL block focused.
    m.s.window_mut(m.w).unwrap().activate(m.b).unwrap();
    m.s.tab_mut(m.b).unwrap().focus(m.blocks[4]).unwrap();
    let r = m.s.merge_tabs(m.w, &[m.other, m.b, m.a], area()).unwrap();
    assert!(m.s.is_valid(), "{:?}", m.s.validate());
    assert_eq!(r.tabs, vec![m.a]);
    assert_eq!(r.closed, vec![m.b, m.other]);
    let win = m.s.window(m.w).unwrap();
    assert_eq!(win.tabs.len(), 1);
    assert_eq!(win.active_tab, Some(m.a));
    let t = m.s.tab(m.a).unwrap();
    assert_eq!((t.name.as_str(), t.color), ("A", Some([1, 2, 3])));
    assert_eq!(t.icon.as_deref(), Some("star"));
    assert_eq!(t.focused, Some(m.blocks[4]));
    let mut got = t.blocks();
    got.sort();
    let mut want = m.blocks.clone();
    want.sort();
    assert_eq!(got, want);
    assert_eq!(m.s.blocks.len(), 7);
}

#[test]
fn distribute_window_docks_its_detached_blocks_and_leaves_other_windows_alone() {
    let mut m = mixed();
    // A second window with a block that is detached from it, and its own tab.
    let other = m.s.new_window(Some("W2"), ssh("web"));
    let other_detached =
        m.s.split_block(other.block, Direction::Right, local())
            .unwrap();
    let d2 = m.s.detach_block(other_detached).unwrap();
    // Detached from this window: from tab B (an ssh block) and one whose origin tab is gone.
    let from_b = m.blocks[4];
    let d1 = m.s.detach_block(from_b).unwrap();
    let (gone_tab, orphan) = m.s.add_tab(m.w, Some("gone"), ssh("db"), false).unwrap();
    let d3 = m.s.detach_block(orphan).unwrap();
    m.s.close_tab(gone_tab).unwrap();
    assert!(m.s.is_valid());
    let other_before = m.s.window(other.window).unwrap().clone();

    let got = m.s.detached_blocks_of(m.w);
    assert_eq!(got, vec![(from_b, Some(m.b)), (orphan, None)]);

    let r = m.s.distribute_window(m.w, "Lokal", area()).unwrap();
    assert!(m.s.is_valid(), "{:?}", m.s.validate());
    assert_eq!(names(&m.s, m.w), ["Lokal", "web", "Ubuntu", "db"]);
    let mut docked = r.docked.clone();
    docked.sort();
    let mut want = vec![d1.window, d3.window];
    want.sort();
    assert_eq!(docked, want);
    assert!(m.s.window(d1.window).is_none() && m.s.window(d3.window).is_none());
    // The other window and its detached block are untouched.
    assert_eq!(m.s.window(other.window), Some(&other_before));
    assert_eq!(m.s.detached_window_of(other_detached), Some(d2.window));
    assert_eq!(m.s.blocks.len(), 10);
}

#[test]
fn the_new_tabs_survive_saving_and_loading() {
    let mut m = mixed();
    m.s.distribute_blocks(m.w, &[m.a, m.b], "Lokal", area())
        .unwrap();
    let json = serde_json::to_string(&m.s).unwrap();
    let back: Session = serde_json::from_str(&json).unwrap();
    assert_eq!(back, m.s);
    assert!(back.is_valid());
}

#[test]
fn errors_and_places() {
    let mut m = mixed();
    assert_eq!(
        m.s.distribute_blocks(WindowId(999), &[m.a], "Lokal", area()),
        Err(SessionError::UnknownWindow(WindowId(999)))
    );
    let d = m.s.detach_block(m.blocks[0]).unwrap();
    assert_eq!(
        m.s.distribute_window(d.window, "Lokal", area()),
        Err(SessionError::Detached(d.window))
    );
    assert_eq!(
        m.s.spec(m.blocks[3]).unwrap().place(),
        BlockPlace::Ssh("web".into())
    );
}

#[test]
fn blocks_detached_from_a_removed_tab_dock_into_the_tab_that_took_its_place() {
    // Distribute: the ssh block detached from A docks into the new tab of its connection.
    let mut m = mixed();
    let d = m.s.detach_block(m.blocks[2]).unwrap();
    let r =
        m.s.distribute_blocks(m.w, &[m.a, m.b], "Lokal", area())
            .unwrap();
    assert!(m.s.is_valid());
    assert_eq!(names(&m.s, m.w), ["Lokal", "web", "Ubuntu", "Lokal"]);
    let web = r.tabs[1];
    assert_eq!(m.s.detached_window_of(m.blocks[2]), Some(d.window));
    assert_eq!(m.s.dock_target(m.blocks[2], None), Some(web));
    // Merge: a block detached from a merged tab docks into the target.
    let mut m = mixed();
    let d = m.s.detach_block(m.blocks[4]).unwrap();
    m.s.merge_tabs(m.w, &[m.a, m.b], area()).unwrap();
    assert!(m.s.is_valid());
    assert_eq!(m.s.detached_window_of(m.blocks[4]), Some(d.window));
    assert_eq!(m.s.dock_target(m.blocks[4], None), Some(m.a));
}
