//! Tests of the inner tabs of a file block.

use super::*;
use crate::view::source::tests::FakeFs;

#[test]
fn the_close_question_hints_read_the_key_table() {
    let line = crate::dialog_keys::line(&close_key_hints())
        .expect("hints")
        .resolve_in(tangram_i18n::Lang::En);
    assert_eq!(line, "Enter: Close · Esc: Cancel");
    assert_eq!(close_key(egui::Key::Enter, true), Some(true));
    assert_eq!(close_key(egui::Key::Escape, true), Some(false));
    // Enter with a modifier is not the answer; Esc is, whatever is held.
    assert_eq!(close_key(egui::Key::Enter, false), None);
    assert_eq!(close_key(egui::Key::Escape, false), Some(false));
    assert_eq!(close_key(egui::Key::Tab, true), None);
}

/// A file view: its file, and whether it has unsaved changes.
struct Fake {
    file: OpenFile,
    log: bool,
    unsaved: bool,
}

impl BlockContent for Fake {
    fn title(&self) -> String {
        self.file
            .path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned()
    }
    fn tooltip(&self) -> String {
        self.file.path.clone()
    }
    fn paint(&mut self, _: &mut Host, _: &egui::Ui, _: &BlockGeom, _: bool, _: Instant) -> Painted {
        Painted::default()
    }
    fn key(&mut self, _: &mut Host, _: &KeyPress) -> bool {
        false
    }
    fn text(&mut self, _: &mut Host, _: &str) {}
    fn spec(&self) -> Option<BlockSpec> {
        if self.log {
            let mut s = BlockSpec::log(self.file.path.clone());
            if let BlockSpec::Log { wrap, .. } = &mut s {
                *wrap = self.file.wrap;
            }
            return Some(s);
        }
        BlockSpec::file_block(vec![self.file.clone()], 0, Source::Local)
    }
    fn unsaved(&self) -> Option<String> {
        self.unsaved.then(|| self.title())
    }
}

use tangram_layout::Source;

fn file(path: &str, cursor: usize) -> OpenFile {
    let mut f = OpenFile::new(path);
    f.cursor = cursor;
    f
}

fn fake(path: &str, cursor: usize) -> Box<dyn BlockContent> {
    Box::new(Fake {
        file: file(path, cursor),
        log: false,
        unsaved: false,
    })
}

fn three() -> FileTabs {
    FileTabs::new(
        FakeFs::handle(),
        vec![fake("/a.md", 1), fake("/b.txt", 2), fake("/c.csv", 3)],
        1,
    )
}

#[test]
fn all_tabs_and_the_active_one_are_stored() {
    let t = three();
    let spec = t.spec().unwrap();
    let (files, active) = spec.file_tabs().unwrap();
    assert_eq!(active, 1);
    assert_eq!(
        files,
        vec![file("/a.md", 1), file("/b.txt", 2), file("/c.csv", 3)]
    );
    // The active file is also the block's file (older versions show it).
    assert!(matches!(&spec, BlockSpec::File { file, .. } if file.path == "/b.txt"));
    // The source of the block, not of the views.
    assert_eq!(spec.source(), Some(&Source::unavailable()));
    assert_eq!(t.title(), "b.txt");
    // A single file stores no tab list.
    let one = FileTabs::new(FakeFs::handle(), vec![fake("/a.md", 4)], 0);
    let BlockSpec::File { tabs, file, .. } = one.spec().unwrap() else {
        panic!()
    };
    assert!(tabs.is_empty());
    assert_eq!(file.cursor, 4);
}

#[test]
fn a_log_tab_is_stored_as_a_file_in_the_log_view() {
    let mut f = file("/var/log/x.log", 0);
    f.wrap = Some(true);
    let t = FileTabs::new(
        FakeFs::handle(),
        vec![
            fake("/a.md", 0),
            Box::new(Fake {
                file: f,
                log: true,
                unsaved: false,
            }),
        ],
        1,
    );
    let (files, _) = t.spec().unwrap().file_tabs().unwrap();
    assert_eq!(files[1].path, "/var/log/x.log");
    assert_eq!(files[1].view, FileView::Log);
    assert_eq!(files[1].wrap, Some(true));
}

#[test]
fn switching_taking_and_adding_tabs() {
    let mut t = three();
    t.step(1);
    assert_eq!(t.active(), 2);
    t.step(1);
    assert_eq!(t.active(), 0, "round");
    t.step(-1);
    assert_eq!(t.active(), 2);
    t.activate(9);
    assert_eq!(t.active(), 2, "out of range: no change");

    let uids = t.uids();
    // Taking the active (last) tab shows the new last one.
    let v = t.take(uids[2]).unwrap();
    assert_eq!(v.title(), "c.csv");
    assert_eq!((t.len(), t.active()), (2, 1));
    // Taking a tab left of the active one keeps the active file.
    t.activate(1);
    t.take(uids[0]).unwrap();
    assert_eq!((t.len(), t.active(), t.title().as_str()), (1, 0, "b.txt"));
    // The last tab never leaves (closing it closes the block).
    assert!(t.take(uids[1]).is_none());
    // A moved view comes in as the last tab and is shown.
    assert_eq!(t.insert(v), 1);
    assert_eq!(t.title(), "c.csv");
    // The serial stays with the tab's place; the file of a tab and its name.
    let u = t.uids()[1];
    assert_eq!(t.file_of(u).map(|f| f.cursor), Some(3));
    assert_eq!(t.name_of(u).as_deref(), Some("c.csv"));
    assert!(t.file_of(12345).is_none());
}

#[test]
fn the_same_file_is_found_once() {
    let t = three();
    assert_eq!(t.position_of_path("/c.csv"), Some(2));
    // POSIX paths keep their case.
    assert_eq!(t.position_of_path("/C.csv"), None);
    assert_eq!(t.position_of_path("/d"), None);
}

#[test]
fn the_same_file_in_another_view_is_another_tab() {
    let mut a = file("/a.md", 0);
    a.view = FileView::Editor;
    let t = FileTabs::new(
        FakeFs::handle(),
        vec![
            Box::new(Fake {
                file: a,
                log: false,
                unsaved: false,
            }),
            fake("/b.txt", 0),
        ],
        0,
    );
    // The editor tab is not the view by file type (Markdown) ...
    assert_eq!(t.position_of_file("/a.md", FileView::Auto), None);
    assert_eq!(t.position_of_file("/a.md", FileView::Markdown), None);
    // ... but `tt edit` finds it, and a plain text file is the same in both ways.
    assert_eq!(t.position_of_file("/a.md", FileView::Editor), Some(0));
    assert_eq!(t.position_of_file("/b.txt", FileView::Auto), Some(1));
    assert_eq!(t.position_of_file("/b.txt", FileView::Editor), Some(1));
    assert_eq!(t.position_of_file("/b.txt", FileView::Table), None);
    assert_eq!(t.position_of_file("/zz", FileView::Auto), None);
}

#[test]
fn unsaved_changes_of_all_tabs_count() {
    let t = FileTabs::new(
        FakeFs::handle(),
        vec![
            Box::new(Fake {
                file: file("/a.md", 0),
                log: false,
                unsaved: true,
            }) as Box<dyn BlockContent>,
            fake("/b.txt", 0),
            Box::new(Fake {
                file: file("/c.csv", 0),
                log: false,
                unsaved: true,
            }),
        ],
        1,
    );
    // Also tabs that are not shown: closing the block or quitting asks for them.
    assert_eq!(t.unsaved_all(), vec!["a.md".to_owned(), "c.csv".to_owned()]);
    assert_eq!(t.unsaved().as_deref(), Some("a.md, c.csv"));
    assert!(three().unsaved().is_none());
}

#[test]
fn actions_of_a_tab_stay_in_the_block() {
    // "Öffnen als Log": Close then Open replaces the tab's view.
    let r = translate(vec![ViewAction::Close, ViewAction::Open(fake("/x.log", 0))]);
    assert_eq!(r.replace.len(), 1);
    assert!(r.add.is_empty() && !r.close && r.rest.is_empty());
    // "Back" with nothing behind: nothing (as before tabs).
    let r = translate(vec![ViewAction::Close]);
    assert!(r.replace.is_empty() && r.add.is_empty() && !r.close && r.rest.is_empty());
    // A view opened without leaving: a new tab.
    let r = translate(vec![ViewAction::Open(fake("/y", 0))]);
    assert_eq!(r.add.len(), 1);
    // The tab closes after its question; other actions go to the app.
    let r = translate(vec![
        ViewAction::CloseFileTab,
        ViewAction::NewTerminal { cwd: "/".into() },
    ]);
    assert!(r.close);
    assert!(matches!(
        r.rest.as_slice(),
        [ViewAction::NewTerminal { .. }]
    ));
}

#[test]
fn windows_paths_match_with_either_separator_and_case() {
    assert!(same_path(true, "C:/T/work/b.txt", r"c:\t\work\B.txt"));
    assert!(!same_path(true, "C:/T/work/b.txt", r"C:\T\work\c.txt"));
    // POSIX: exactly.
    assert!(same_path(false, "/a/b", "/a/b"));
    assert!(!same_path(false, "/a/B", "/a/b"));
    assert!(!same_path(false, r"/a\b", "/a/b"));
}

fn dirty(path: &str, cursor: usize) -> Box<dyn BlockContent> {
    Box::new(Fake {
        file: file(path, cursor),
        log: false,
        unsaved: true,
    })
}

/// (title, cursor, unsaved) of every tab, in order.
fn tab_states(t: &FileTabs) -> Vec<(String, usize, bool)> {
    t.tabs
        .iter()
        .map(|tab| {
            let v = tab.view.as_ref();
            let cursor = tab_file(v).unwrap().cursor;
            (v.title(), cursor, v.unsaved().is_some())
        })
        .collect()
}

#[test]
fn a_whole_block_docks_with_all_its_files() {
    let mut from = FileTabs::new(
        FakeFs::handle(),
        vec![fake("/d.txt", 7), dirty("/e.txt", 8)],
        1,
    );
    let (views, active) = from.take_all();
    assert_eq!((views.len(), active, from.len()), (2, 1, 0));
    let mut into = three();
    let spare = into.absorb(views, active);
    assert!(spare.is_empty());
    assert_eq!(
        tab_states(&into),
        vec![
            ("a.md".into(), 1, false),
            ("b.txt".into(), 2, false),
            ("c.csv".into(), 3, false),
            ("d.txt".into(), 7, false),
            ("e.txt".into(), 8, true),
        ]
    );
    // The file that was shown in the docked block is shown.
    assert_eq!(into.active(), 4);
    assert_eq!(into.spec().unwrap().file_tabs().unwrap().0.len(), 5);
}

#[test]
fn docking_never_doubles_a_file_nor_loses_changes() {
    // Target: a.md clean, b.txt unsaved, c.csv clean.
    let mut into = FileTabs::new(
        FakeFs::handle(),
        vec![fake("/a.md", 1), dirty("/b.txt", 2), fake("/c.csv", 3)],
        2,
    );
    // Incoming: a.md clean (dropped), b.txt unsaved (both kept), c.csv unsaved (replaces).
    let views = vec![fake("/a.md", 10), dirty("/b.txt", 20), dirty("/c.csv", 30)];
    let spare = into.absorb(views, 0);
    let spare: Vec<(String, usize)> = spare
        .iter()
        .map(|v| (v.title(), tab_file(v.as_ref()).unwrap().cursor))
        .collect();
    // The clean incoming a.md and the clean c.csv that was here are not needed.
    assert_eq!(spare, vec![("a.md".into(), 10), ("c.csv".into(), 3)]);
    assert_eq!(
        tab_states(&into),
        vec![
            ("a.md".into(), 1, false),
            ("b.txt".into(), 2, true),
            ("c.csv".into(), 30, true),
            ("b.txt".into(), 20, true),
        ]
    );
    // The incoming shown file (a.md) is shown: the tab that was there already.
    assert_eq!(into.active(), 0);
}

/// The output of `tt view` in a tab: no file; `running` while its command runs.
struct FakeStream {
    title: String,
    running: bool,
}

impl BlockContent for FakeStream {
    fn title(&self) -> String {
        self.title.clone()
    }
    fn tooltip(&self) -> String {
        self.title.clone()
    }
    fn paint(&mut self, _: &mut Host, _: &egui::Ui, _: &BlockGeom, _: bool, _: Instant) -> Painted {
        Painted::default()
    }
    fn key(&mut self, _: &mut Host, _: &KeyPress) -> bool {
        false
    }
    fn text(&mut self, _: &mut Host, _: &str) {}
    fn spec(&self) -> Option<BlockSpec> {
        Some(BlockSpec::stream(self.title.clone(), true, None, 3))
    }
    fn running_command(&self) -> Option<Vec<String>> {
        self.running.then(|| vec!["ping".to_owned()])
    }
}

fn stream(title: &str, running: bool) -> Box<dyn BlockContent> {
    Box::new(FakeStream {
        title: title.to_owned(),
        running,
    })
}

#[test]
fn output_streams_are_stored_as_stream_tabs() {
    let t = FileTabs::new(
        FakeFs::handle(),
        vec![fake("/a.md", 1), stream("ping -t x", false)],
        1,
    );
    let (files, active) = t.spec().unwrap().file_tabs().unwrap();
    assert_eq!(active, 1);
    assert_eq!(files[0], file("/a.md", 1));
    assert!(files[1].is_stream() && files[1].path.is_empty());
    assert_eq!(
        files[1]
            .stream
            .as_ref()
            .map(|s| (s.title.as_str(), s.command)),
        Some(("ping -t x", true))
    );
    // The drag label of a stream is its title, not an empty file name.
    let uid = t.uids()[1];
    assert_eq!(t.name_of(uid).as_deref(), Some("ping -t x"));
}

#[test]
fn every_stream_is_a_tab_of_its_own() {
    let t = FileTabs::new(
        FakeFs::handle(),
        vec![stream("", false), fake("/a.md", 0)],
        0,
    );
    // No path: never "the same file" (a second `| tt view` gets a tab of its own, a moved
    // stream tab fits into any file block of the connection).
    assert_eq!(t.position_of_path(""), None);
    assert_eq!(t.position_of_file("", FileView::Stream), None);
    assert_eq!(t.position_of_file("", FileView::Auto), None);
    assert_eq!(t.position_of_path("/a.md"), Some(1));
    assert!(t.has_streams());
    assert!(!three().has_streams());

    // Docking a block with streams keeps all of them, also the clean ones.
    let mut into = FileTabs::new(FakeFs::handle(), vec![stream("", false)], 0);
    let spare = into.absorb(vec![stream("", false), stream("ping", true)], 1);
    assert!(spare.is_empty());
    assert_eq!(into.len(), 3);
    assert_eq!(into.active(), 2);
}

#[test]
fn a_running_stream_behind_another_tab_still_counts() {
    let t = FileTabs::new(
        FakeFs::handle(),
        vec![fake("/a.md", 0), stream("ping x", true)],
        0,
    );
    assert_eq!(t.running_command(), Some(vec!["ping".to_owned()]));
    let idle = FileTabs::new(
        FakeFs::handle(),
        vec![fake("/a.md", 0), stream("ping x", false)],
        0,
    );
    assert_eq!(idle.running_command(), None);
}

#[test]
fn a_dropped_tab_goes_to_the_gap_and_the_order_is_stored() {
    let paths = |t: &FileTabs| {
        let spec = t.spec().unwrap();
        let (files, active) = spec.file_tabs().unwrap();
        (
            files.into_iter().map(|f| f.path).collect::<Vec<_>>(),
            active,
        )
    };
    let mut t = three();
    let uids = t.uids();
    // Dropped on its own place (before itself or behind itself): nothing changes.
    assert!(!t.reorder(uids[0], 0));
    assert!(!t.reorder(uids[0], 1));
    assert!(!t.reorder(uids[2], 3));
    // The first tab behind the last: the shown tab (b) stays shown, now at index 0.
    assert!(t.reorder(uids[0], 3));
    assert_eq!(
        paths(&t),
        (vec!["/b.txt".into(), "/c.csv".into(), "/a.md".into()], 0)
    );
    // The last tab (a) to the front, the shown tab (b) moves to index 1.
    assert!(t.reorder(uids[0], 0));
    assert_eq!(
        paths(&t),
        (vec!["/a.md".into(), "/b.txt".into(), "/c.csv".into()], 1)
    );
    // Dragging the shown tab itself keeps it shown.
    assert!(t.reorder(uids[1], 3));
    assert_eq!(
        paths(&t),
        (vec!["/a.md".into(), "/c.csv".into(), "/b.txt".into()], 2)
    );
    // An unknown tab does nothing.
    assert!(!t.reorder(u64::MAX, 0));
}

#[test]
fn gaps_map_to_the_new_index() {
    assert_eq!(reorder_target(0, 2, 3), Some(1));
    assert_eq!(reorder_target(2, 0, 3), Some(0));
    assert_eq!(reorder_target(1, 1, 3), None);
    assert_eq!(reorder_target(1, 2, 3), None);
    assert_eq!(reorder_target(0, 9, 3), Some(2));
}

#[test]
fn long_titles_are_cut_with_an_ellipsis() {
    let w = |s: &str| s.chars().count() as f32 * 10.0;
    assert_eq!(fit_text("a.md", 100.0, w), "a.md");
    assert_eq!(fit_text("config.toml", 110.0, w), "config.toml");
    assert_eq!(fit_text("configuration.toml", 70.0, w), "config\u{2026}");
    assert_eq!(fit_text("abc", 5.0, w), "\u{2026}");
    assert_eq!(fit_text("ä€😀xyz", 40.0, w), "ä€😀\u{2026}");
}

#[test]
fn the_list_button_appears_when_tabs_do_not_fit() {
    assert!(!overflows(3, 90.0, 270.0));
    assert!(overflows(3, 90.0, 269.0));
    assert!(!overflows(1, 90.0, 90.0));
}
