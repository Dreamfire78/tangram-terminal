//! Groups of the "Verwalten" list: the tree rows built from the group paths of the connections (`a/b/c`), the
//! connections below a group (for "Alle öffnen") and the group names the form suggests.
//!
//! Pure functions over the list of `ManageItem`s, so they are testable without a window.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use super::{ManageItem, Target};

/// Open all connections of a group at once without asking only up to this many. Eight blocks still arrange in a
/// tidy 2 x 4 grid and eight sign-ins at once are what a person can follow; beyond that it is more likely a
/// mistaken click on a big group than an intention, and it opens that many network connections at the same time.
pub(crate) const OPEN_ALL_ASK_ABOVE: usize = 8;

/// One row of the tree of "Verwalten".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MRow {
    /// A group: its full path, how deep it lies (0 = top level), the connections in it and below it (of those
    /// that match the search) and whether it is folded.
    Group {
        path: String,
        depth: usize,
        count: usize,
        folded: bool,
    },
    /// A connection (index into the list of items), `depth` levels below the top.
    Entry { idx: usize, depth: usize },
}

#[cfg(test)]
impl MRow {
    pub fn depth(&self) -> usize {
        match self {
            MRow::Group { depth, .. } | MRow::Entry { depth, .. } => *depth,
        }
    }
}

/// The last segment of a group path (its name).
pub(crate) fn group_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn segments(path: &str) -> Vec<String> {
    path.split('/').map(str::to_lowercase).collect()
}

fn order(a: &str, b: &str) -> Ordering {
    segments(a).cmp(&segments(b)).then_with(|| a.cmp(b))
}

/// Whether `path` is `group` or lies below it.
pub(crate) fn within(path: &str, group: &str) -> bool {
    path == group
        || path
            .strip_prefix(group)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The path and all its ancestors (`a/b/c` -> `a`, `a/b`, `a/b/c`).
fn with_ancestors(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = path[at..].find('/') {
        out.push(path[..at + i].to_owned());
        at += i + 1;
    }
    out.push(path.to_owned());
    out
}

/// The rows of the list: connections without a group first (in their order), then the groups as a tree
/// (sorted by name; in a group its connections before its subgroups). `visible` are the items that match the
/// search. While searching, groups stay open (a fold would hide what was found).
pub(crate) fn rows(
    items: &[ManageItem],
    visible: &[usize],
    folded: &BTreeSet<String>,
    searching: bool,
) -> Vec<MRow> {
    let mut out: Vec<MRow> = visible
        .iter()
        .copied()
        .filter(|&i| items.get(i).is_some_and(|it| it.entry.group.is_empty()))
        .map(|idx| MRow::Entry { idx, depth: 0 })
        .collect();
    let mut paths: BTreeSet<String> = BTreeSet::new();
    for &i in visible {
        if let Some(it) = items.get(i).filter(|it| !it.entry.group.is_empty()) {
            paths.extend(with_ancestors(&it.entry.group));
        }
    }
    let mut paths: Vec<String> = paths.into_iter().collect();
    paths.sort_by(|a, b| order(a, b));
    let is_folded = |p: &str| !searching && folded.contains(p);
    for path in &paths {
        // A folded ancestor hides the whole subtree.
        let hidden = with_ancestors(path)
            .iter()
            .take_while(|a| *a != path)
            .any(|a| is_folded(a));
        if hidden {
            continue;
        }
        let depth = path.matches('/').count();
        let members = || {
            visible
                .iter()
                .copied()
                .filter(move |&i| items.get(i).is_some_and(|it| within(&it.entry.group, path)))
        };
        let folded_here = is_folded(path);
        out.push(MRow::Group {
            path: path.clone(),
            depth,
            count: members().count(),
            folded: folded_here,
        });
        if !folded_here {
            out.extend(
                members()
                    .filter(|&i| items.get(i).is_some_and(|it| it.entry.group == *path))
                    .map(|idx| MRow::Entry {
                        idx,
                        depth: depth + 1,
                    }),
            );
        }
    }
    out
}

/// The connections in `group` and below it, in list order (indices into `items`; only those that can be opened).
pub(crate) fn members(items: &[ManageItem], group: &str) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| within(&it.entry.group, group) && it.target().is_some())
        .map(|(i, _)| i)
        .collect()
}

/// The targets of [`members`].
pub(crate) fn member_targets(items: &[ManageItem], group: &str) -> Vec<Target> {
    members(items, group)
        .into_iter()
        .filter_map(|i| items.get(i).and_then(ManageItem::target))
        .collect()
}

/// Every group path in use, with its ancestors, sorted: the suggestions of the form.
pub(crate) fn known_groups(items: &[ManageItem]) -> Vec<String> {
    let mut set: BTreeSet<String> = BTreeSet::new();
    for it in items.iter().filter(|it| !it.entry.group.is_empty()) {
        set.extend(with_ancestors(&it.entry.group));
    }
    let mut v: Vec<String> = set.into_iter().collect();
    v.sort_by(|a, b| order(a, b));
    v
}

/// The groups to suggest for what is typed: those that contain the text (ignoring case) but are not it.
pub(crate) fn suggestions(known: &[String], typed: &str, max: usize) -> Vec<String> {
    let typed = typed.trim().to_lowercase();
    known
        .iter()
        .filter(|g| {
            let l = g.to_lowercase();
            l != typed && l.contains(&typed)
        })
        .take(max)
        .cloned()
        .collect()
}

#[cfg(test)]
#[path = "groups_tests.rs"]
mod tests;
