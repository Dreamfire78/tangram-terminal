use super::*;
use tangram_config::{ConnectionEntry, ConnectionKind, ConnectionSource};
use tangram_i18n::Text;

fn item(name: &str, kind: ConnectionKind, tags: &[&str]) -> ManageItem {
    ManageItem {
        entry: ConnectionEntry {
            id: name.into(),
            name: name.into(),
            source: ConnectionSource::Own,
            kind,
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            file: None,
        },
        detail: Text::data(String::new()),
        remembered: false,
        unused: Vec::new(),
        overridden: false,
    }
}

fn items() -> Vec<ManageItem> {
    vec![
        item("plain", ConnectionKind::Ssh, &[]),
        item("web", ConnectionKind::Ssh, &["kundeA", "prod"]),
        item("db", ConnectionKind::Ssh, &["Prod"]),
        item("dev", ConnectionKind::Wsl, &["kundeA"]),
        item("pc", ConnectionKind::Rdp, &["kundeB"]),
        item("shell", ConnectionKind::Local, &["kundeA"]),
    ]
}

fn all(items: &[ManageItem]) -> Vec<usize> {
    (0..items.len()).collect()
}

fn q(s: &str) -> TagQuery {
    TagQuery::parse(s)
}

/// A readable form of the rows: `T:name(count)` for sections, the name for connections, indented by depth.
fn show(items: &[ManageItem], rows: &[MRow]) -> Vec<String> {
    rows.iter()
        .map(|r| {
            let pad = " ".repeat(r.depth());
            match r {
                MRow::Tag {
                    name,
                    count,
                    folded,
                    ..
                } => format!("{pad}T:{name}({count}){}", if *folded { "+" } else { "" }),
                MRow::Entry { idx, .. } => format!("{pad}{}", items[*idx].entry.name),
                MRow::File { id, count, folded } => {
                    format!("F:{id}({count}){}", if *folded { "+" } else { "" })
                }
            }
        })
        .collect()
}

/// The rows without linked files.
fn rows(
    items: &[ManageItem],
    visible: &[usize],
    folded: &BTreeSet<String>,
    query: &TagQuery,
    searching: bool,
    flat: bool,
) -> Vec<MRow> {
    file_rows(items, visible, folded, query, searching, flat, &[])
}

fn file_rows(
    items: &[ManageItem],
    visible: &[usize],
    folded: &BTreeSet<String>,
    query: &TagQuery,
    searching: bool,
    flat: bool,
    files: &[FileHead],
) -> Vec<MRow> {
    super::rows(
        items,
        visible,
        &RowsCx {
            folded,
            query,
            searching,
            flat,
            files,
        },
    )
}

fn no_chip(_: &ManageItem) -> String {
    String::new()
}

#[test]
fn without_tags_the_list_is_flat_as_before() {
    let flat: Vec<ManageItem> = items()
        .into_iter()
        .map(|mut i| {
            i.entry.tags.clear();
            i
        })
        .collect();
    let rows = rows(&flat, &all(&flat), &BTreeSet::new(), &q(""), false, false);
    assert_eq!(rows.len(), flat.len());
    assert!(
        rows.iter()
            .all(|r| matches!(r, MRow::Entry { depth: 0, .. }))
    );
}

#[test]
fn a_connection_with_two_tags_is_in_both_sections() {
    let it = items();
    let r = rows(&it, &all(&it), &BTreeSet::new(), &q(""), false, false);
    assert_eq!(
        show(&it, &r),
        vec![
            "plain",
            "T:kundeA(3)",
            " web",
            " dev",
            " shell",
            "T:kundeB(1)",
            " pc",
            "T:prod(2)",
            " web",
            " db",
        ]
    );
}

#[test]
fn a_folded_section_hides_its_connections_unless_searching() {
    let it = items();
    let folded: BTreeSet<String> = ["kundea".to_owned()].into();
    let r = rows(&it, &all(&it), &folded, &q(""), false, false);
    let s = show(&it, &r);
    assert!(s.contains(&"T:kundeA(3)+".to_owned()));
    assert!(!s.contains(&" dev".to_owned()));
    // While searching nothing is hidden.
    let r = rows(&it, &all(&it), &folded, &q(""), true, false);
    assert!(show(&it, &r).contains(&" dev".to_owned()));
}

#[test]
fn a_tag_filter_lists_only_the_named_sections() {
    let it = items();
    let vis = filter(&it, "#prod", no_chip);
    let r = rows(&it, &vis, &BTreeSet::new(), &q("#prod"), true, false);
    assert_eq!(show(&it, &r), vec!["T:prod(2)", " web", " db"]);
    // Two filters are an OR.
    let vis = filter(&it, "#kundeB #prod", no_chip);
    let r = rows(
        &it,
        &vis,
        &BTreeSet::new(),
        &q("#kundeB #prod"),
        true,
        false,
    );
    assert_eq!(
        show(&it, &r),
        vec!["T:kundeB(1)", " pc", "T:prod(2)", " web", " db"]
    );
}

#[test]
fn the_search_combines_tag_prefixes_with_words() {
    let it = items();
    let names = |f: &str| -> Vec<String> {
        filter(&it, f, no_chip)
            .into_iter()
            .map(|i| it[i].entry.name.clone())
            .collect()
    };
    assert_eq!(names("#pr"), ["web", "db"]);
    assert_eq!(names("#pr we"), ["web"]);
    assert_eq!(names("#"), names(""));
    assert_eq!(names("#zzz"), Vec::<String>::new());
    // A plain word finds a tag too.
    assert_eq!(names("kundeb"), ["pc"]);
}

#[test]
fn open_all_takes_every_openable_connection_of_the_tag() {
    let it = items();
    let names: Vec<String> = members(&it, "KUNDEA", None)
        .into_iter()
        .map(|i| it[i].entry.name.clone())
        .collect();
    assert_eq!(names, ["web", "dev", "shell"]);
    assert_eq!(member_targets(&it, "prod", None).len(), 2);
    assert!(member_targets(&it, "nothing", None).is_empty());
    // The most used first.
    assert_eq!(known_tags(&it), ["kundeA", "prod", "kundeB"]);
}

fn linked(name: &str, file: &str, kind: ConnectionKind, tags: &[&str]) -> ManageItem {
    let mut it = item(name, kind, tags);
    it.entry.id = tangram_config::linked_id(file, name);
    it.entry.source = ConnectionSource::Linked;
    it.entry.file = Some(tangram_config::LinkedRef {
        id: file.into(),
        name: format!("Team {file}"),
    });
    it
}

fn head(id: &str, folded: bool) -> FileHead {
    FileHead {
        count: 0,
        id: id.into(),
        name: format!("Team {id}"),
        folded,
        state: None,
        problem: false,
        tip: None,
        extra: Default::default(),
    }
}

/// Own connections, then two linked files (the second one is empty).
fn with_files() -> (Vec<ManageItem>, Vec<FileHead>) {
    let mut it = items();
    it.push(linked("app", "aaa", ConnectionKind::Ssh, &["prod"]));
    it.push(linked("db", "aaa", ConnectionKind::Rdp, &[]));
    it.push(linked("db", "aaa", ConnectionKind::Ssh, &[]));
    (it, vec![head("aaa", false), head("bbb", false)])
}

#[test]
fn linked_files_follow_the_own_connections_in_blocks() {
    let (it, files) = with_files();
    let r = file_rows(
        &it,
        &all(&it),
        &BTreeSet::new(),
        &q(""),
        false,
        false,
        &files,
    );
    assert_eq!(
        show(&it, &r),
        vec![
            "plain",
            "T:kundeA(3)",
            " web",
            " dev",
            " shell",
            "T:kundeB(1)",
            " pc",
            "T:prod(2)",
            " web",
            " db",
            "F:aaa(3)",
            " db",
            " db",
            " T:prod(1)",
            "  app",
            // An empty (or unreadable) file keeps its head.
            "F:bbb(0)",
        ]
    );
    // Flat: every connection once, the blocks stay.
    let r = file_rows(
        &it,
        &all(&it),
        &BTreeSet::new(),
        &q(""),
        false,
        true,
        &files,
    );
    let s = show(&it, &r);
    assert_eq!(
        &s[s.len() - 5..],
        ["F:aaa(3)", " app", " db", " db", "F:bbb(0)"]
    );
}

#[test]
fn a_folded_block_shows_only_its_head_unless_searching() {
    let (it, mut files) = with_files();
    files[0].folded = true;
    let r = file_rows(
        &it,
        &all(&it),
        &BTreeSet::new(),
        &q(""),
        false,
        false,
        &files,
    );
    let s = show(&it, &r);
    assert_eq!(&s[s.len() - 2..], ["F:aaa(3)+", "F:bbb(0)"]);
    // While searching the hits are all shown; blocks without a hit are left out.
    let vis = filter(&it, "app", no_chip);
    let r = file_rows(&it, &vis, &BTreeSet::new(), &q("app"), true, false, &files);
    assert_eq!(show(&it, &r), ["F:aaa(1)", " T:prod(1)", "  app"]);
    // `#tag` across all blocks: the own section and the one of the file.
    let vis = filter(&it, "#prod", no_chip);
    let r = file_rows(
        &it,
        &vis,
        &BTreeSet::new(),
        &q("#prod"),
        true,
        false,
        &files,
    );
    assert_eq!(
        show(&it, &r),
        [
            "T:prod(2)",
            " web",
            " db",
            "F:aaa(1)",
            " T:prod(1)",
            "  app"
        ]
    );
}

#[test]
fn tag_sections_of_a_block_fold_on_their_own() {
    let (it, files) = with_files();
    let folded: BTreeSet<String> = [fold_key("prod", Some("aaa"))].into();
    let r = file_rows(&it, &all(&it), &folded, &q(""), false, false, &files);
    let s = show(&it, &r);
    // The own section stays open, the one in the block is folded.
    assert!(s.contains(&"T:prod(2)".to_owned()));
    assert!(s.contains(&" T:prod(1)+".to_owned()));
    assert!(!s.contains(&"  app".to_owned()));
    // "Alle öffnen" of a section takes only the connections of its part.
    assert_eq!(member_targets(&it, "prod", None).len(), 2);
    assert_eq!(member_targets(&it, "prod", Some("aaa")).len(), 1);
}
