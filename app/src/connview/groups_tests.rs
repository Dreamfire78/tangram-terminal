use super::*;
use tangram_config::{ConnectionEntry, ConnectionKind, ConnectionSource};
use tangram_i18n::Text;

fn item(name: &str, kind: ConnectionKind, group: &str) -> ManageItem {
    ManageItem {
        entry: ConnectionEntry {
            id: name.into(),
            name: name.into(),
            source: ConnectionSource::Own,
            kind,
            group: group.into(),
        },
        detail: Text::data(String::new()),
        remembered: false,
    }
}

fn items() -> Vec<ManageItem> {
    vec![
        item("plain", ConnectionKind::Ssh, ""),
        item("web", ConnectionKind::Ssh, "Kunde A/Prod"),
        item("db", ConnectionKind::Ssh, "Kunde A/Prod"),
        item("dev", ConnectionKind::Wsl, "Kunde A"),
        item("pc", ConnectionKind::Rdp, "kunde b"),
        item("shell", ConnectionKind::Local, "Kunde A"),
    ]
}

fn all(items: &[ManageItem]) -> Vec<usize> {
    (0..items.len()).collect()
}

/// A readable form of the rows: `G:path(count)` for groups, the name for connections, indented by depth.
fn show(items: &[ManageItem], rows: &[MRow]) -> Vec<String> {
    rows.iter()
        .map(|r| {
            let pad = " ".repeat(r.depth());
            match r {
                MRow::Group {
                    path,
                    count,
                    folded,
                    ..
                } => format!(
                    "{pad}G:{}({count}){}",
                    group_name(path),
                    if *folded { "+" } else { "" }
                ),
                MRow::Entry { idx, .. } => format!("{pad}{}", items[*idx].entry.name),
            }
        })
        .collect()
}

#[test]
fn without_groups_the_list_is_flat_as_before() {
    let flat: Vec<ManageItem> = items()
        .into_iter()
        .map(|mut i| {
            i.entry.group.clear();
            i
        })
        .collect();
    let rows = rows(&flat, &all(&flat), &BTreeSet::new(), false);
    assert_eq!(rows.len(), flat.len());
    assert!(
        rows.iter()
            .all(|r| matches!(r, MRow::Entry { depth: 0, .. }))
    );
}

#[test]
fn groups_form_a_tree_with_ungrouped_connections_on_top() {
    let it = items();
    let r = rows(&it, &all(&it), &BTreeSet::new(), false);
    assert_eq!(
        show(&it, &r),
        vec![
            "plain",
            "G:Kunde A(4)",
            " dev",
            " shell",
            " G:Prod(2)",
            "  web",
            "  db",
            "G:kunde b(1)",
            " pc",
        ]
    );
}

#[test]
fn a_fold_hides_the_group_and_its_subgroups_but_a_search_opens_all() {
    let it = items();
    let folded: BTreeSet<String> = ["Kunde A".to_owned()].into();
    let r = rows(&it, &all(&it), &folded, false);
    assert_eq!(
        show(&it, &r),
        vec!["plain", "G:Kunde A(4)+", "G:kunde b(1)", " pc"]
    );
    // Only the subgroup folded: its parent stays open.
    let folded: BTreeSet<String> = ["Kunde A/Prod".to_owned()].into();
    let r = rows(&it, &all(&it), &folded, false);
    assert!(show(&it, &r).contains(&" G:Prod(2)+".to_owned()));
    assert!(!show(&it, &r).contains(&"  web".to_owned()));
    // Searching shows everything that was found.
    let folded: BTreeSet<String> = ["Kunde A".to_owned()].into();
    let r = rows(&it, &[1, 2], &folded, true);
    assert_eq!(
        show(&it, &r),
        vec!["G:Kunde A(2)", " G:Prod(2)", "  web", "  db"]
    );
}

#[test]
fn members_include_subgroups_and_skip_what_cannot_open() {
    let it = items();
    // The group and its subgroup (the local shell has no target of a block here, it is a Local one: it opens).
    let m: Vec<&str> = members(&it, "Kunde A")
        .into_iter()
        .map(|i| it[i].entry.name.as_str())
        .collect();
    assert_eq!(m, vec!["web", "db", "dev", "shell"]);
    // "Kunde" is no group: a prefix of the text is not a group.
    assert!(members(&it, "Kunde").is_empty());
    assert!(within("Kunde A/Prod", "Kunde A"));
    assert!(!within("Kunde AB", "Kunde A"));
    let targets = member_targets(&it, "Kunde A/Prod");
    assert_eq!(
        targets,
        vec![
            Target::Ssh {
                name: "web".into(),
                key: None
            },
            Target::Ssh {
                name: "db".into(),
                key: None
            }
        ]
    );
}

#[test]
fn known_groups_include_the_parents_and_suggest_by_text() {
    let it = items();
    let known = known_groups(&it);
    assert_eq!(known, vec!["Kunde A", "Kunde A/Prod", "kunde b"]);
    assert_eq!(
        suggestions(&known, "prod", 5),
        vec!["Kunde A/Prod".to_owned()]
    );
    // What is typed completely is not suggested again; nothing typed suggests everything.
    assert_eq!(
        suggestions(&known, "Kunde A", 5),
        vec!["Kunde A/Prod".to_owned()]
    );
    assert_eq!(suggestions(&known, "", 2).len(), 2);
}
