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
        },
        detail: Text::data(String::new()),
        remembered: false,
        unused: Vec::new(),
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
                } => format!("{pad}T:{name}({count}){}", if *folded { "+" } else { "" }),
                MRow::Entry { idx, .. } => format!("{pad}{}", items[*idx].entry.name),
            }
        })
        .collect()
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
    let names: Vec<String> = members(&it, "KUNDEA")
        .into_iter()
        .map(|i| it[i].entry.name.clone())
        .collect();
    assert_eq!(names, ["web", "dev", "shell"]);
    assert_eq!(member_targets(&it, "prod").len(), 2);
    assert!(member_targets(&it, "nothing").is_empty());
    assert_eq!(known_tags(&it), ["kundeA", "kundeB", "prod"]);
}
