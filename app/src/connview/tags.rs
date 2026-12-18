//! Tags of the "Verwalten" list: the rows (connections without a tag first, then one section per tag), the
//! connections of a tag (for "Alle öffnen") and the search with `#tag`.
//!
//! A connection with several tags appears in each of their sections. The connections of linked connection files
//! follow the own ones in one block per file (its head can be folded); inside a block the same view applies (by
//! tags or flat), its tag sections are its own. Pure functions over the list of `ManageItem`s, so they are
//! testable without a window.

use std::collections::BTreeSet;

use tangram_config::TagQuery;

use super::{FileHead, ManageItem, Target};

/// Open all connections of a tag at once without asking only up to this many. Eight blocks still arrange in a
/// tidy 2 x 4 grid and eight sign-ins at once are what a person can follow; beyond that it is more likely a
/// mistaken click on a big tag than an intention, and it opens that many network connections at the same time.
pub(crate) const OPEN_ALL_ASK_ABOVE: usize = 8;

/// One row of the list of "Verwalten".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MRow {
    /// The section of a tag: its name (as first typed), the connections in it (of those that match the
    /// search) and whether it is folded. `file`: the section is inside the block of this linked file.
    Tag {
        name: String,
        count: usize,
        folded: bool,
        file: Option<String>,
        depth: usize,
    },
    /// A connection (index into the list of items): `depth` 0 without a tag, 1 below a tag section (one more
    /// inside the block of a linked file).
    Entry { idx: usize, depth: usize },
    /// The head of the block of linked file `id`: its connections (of those that match the search) and whether
    /// the block is folded.
    File {
        id: String,
        count: usize,
        folded: bool,
    },
}

impl MRow {
    /// How far the row is indented.
    #[cfg(test)]
    pub fn depth(&self) -> usize {
        match self {
            MRow::Tag { depth, .. } | MRow::Entry { depth, .. } => *depth,
            MRow::File { .. } => 0,
        }
    }
}

/// The key under which the fold state of a tag is kept (ignoring case); a tag inside the block of a linked file
/// is folded on its own (`file`).
pub(crate) fn fold_key(tag: &str, file: Option<&str>) -> String {
    match file {
        Some(f) => format!("{}/{}", f.to_lowercase(), tag.to_lowercase()),
        None => tag.to_lowercase(),
    }
}

/// The linked file item `it` belongs to (lower case), if it is one of `files`.
pub(crate) fn file_of<'a>(it: &ManageItem, files: &'a [FileHead]) -> Option<&'a FileHead> {
    let f = it.entry.file.as_ref()?;
    files.iter().find(|h| h.id.eq_ignore_ascii_case(&f.id))
}

fn has_tag(item: &ManageItem, tag: &str) -> bool {
    item.entry.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
}

/// The tags to make sections of: those of the shown connections; with a tag filter only the ones it names (a
/// connection found by `#prod` is not listed again under its other tags).
fn section_tags(items: &[ManageItem], visible: &[usize], query: &TagQuery) -> Vec<String> {
    let lists = visible
        .iter()
        .filter_map(|&i| items.get(i))
        .map(|it| it.entry.tags.as_slice());
    let mut tags = tangram_config::known_tags(lists);
    if query.has_tags() {
        tags.retain(|t| query.matches_tags(std::slice::from_ref(t)));
    }
    tags
}

/// How the rows are made: the fold states, the search and the view.
pub(crate) struct RowsCx<'a> {
    /// Folded tag sections (by [`fold_key`]).
    pub folded: &'a BTreeSet<String>,
    pub query: &'a TagQuery,
    /// A search is typed: sections and blocks stay open (a fold would hide what was found), blocks without a
    /// match are left out.
    pub searching: bool,
    /// No sections, every connection once (also inside the blocks).
    pub flat: bool,
    /// The linked files in the order of their blocks.
    pub files: &'a [FileHead],
}

/// The rows of the list: the own connections first – those without a tag (in their order), then one section per
/// tag (sorted by name, ignoring case) with its connections – then one block per linked file with its connections
/// arranged the same way. `visible` are the items that match the search.
pub(crate) fn rows(items: &[ManageItem], visible: &[usize], cx: &RowsCx) -> Vec<MRow> {
    let (own, linked): (Vec<usize>, Vec<usize>) = visible
        .iter()
        .copied()
        .filter(|&i| items.get(i).is_some())
        .partition(|&i| {
            items
                .get(i)
                .is_none_or(|it| file_of(it, cx.files).is_none())
        });
    let mut out = section_rows(items, &own, cx, None, 0);
    for head in cx.files {
        let members: Vec<usize> = linked
            .iter()
            .copied()
            .filter(|&i| {
                items
                    .get(i)
                    .and_then(|it| file_of(it, cx.files))
                    .is_some_and(|h| h.id == head.id)
            })
            .collect();
        if cx.searching && members.is_empty() {
            continue;
        }
        let folded = !cx.searching && head.folded;
        out.push(MRow::File {
            id: head.id.clone(),
            count: members.len(),
            folded,
        });
        if !folded {
            out.extend(section_rows(items, &members, cx, Some(&head.id), 1));
        }
    }
    out
}

/// The rows of one part of the list (the own connections, or the block of linked file `file`), indented by
/// `depth`.
fn section_rows(
    items: &[ManageItem],
    visible: &[usize],
    cx: &RowsCx,
    file: Option<&str>,
    depth: usize,
) -> Vec<MRow> {
    if cx.flat {
        // One flat list: every connection once (its tags are chips in the row), no sections.
        return visible
            .iter()
            .map(|&idx| MRow::Entry { idx, depth })
            .collect();
    }
    let mut out: Vec<MRow> = visible
        .iter()
        .copied()
        .filter(|&i| items.get(i).is_some_and(|it| it.entry.tags.is_empty()))
        .map(|idx| MRow::Entry { idx, depth })
        .collect();
    for tag in section_tags(items, visible, cx.query) {
        let members: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|&i| items.get(i).is_some_and(|it| has_tag(it, &tag)))
            .collect();
        let folded_here = !cx.searching && cx.folded.contains(&fold_key(&tag, file));
        out.push(MRow::Tag {
            name: tag,
            count: members.len(),
            folded: folded_here,
            file: file.map(str::to_owned),
            depth,
        });
        if !folded_here {
            out.extend(members.into_iter().map(|idx| MRow::Entry {
                idx,
                depth: depth + 1,
            }));
        }
    }
    out
}

/// Whether item `it` is in the part of the list of `file` (`None`: the own connections).
pub(crate) fn in_part(it: &ManageItem, file: Option<&str>) -> bool {
    match (&it.entry.file, file) {
        (Some(f), Some(want)) => f.id.eq_ignore_ascii_case(want),
        (None, None) => true,
        // A connection of a file that has no block counts as an own one (never hidden).
        (Some(_), None) | (None, Some(_)) => false,
    }
}

/// The connections with `tag` in the part of `file`, in list order (indices into `items`; only those that can be
/// opened).
pub(crate) fn members(items: &[ManageItem], tag: &str, file: Option<&str>) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| has_tag(it, tag) && in_part(it, file) && it.target().is_some())
        .map(|(i, _)| i)
        .collect()
}

/// The targets of [`members`].
pub(crate) fn member_targets(items: &[ManageItem], tag: &str, file: Option<&str>) -> Vec<Target> {
    members(items, tag, file)
        .into_iter()
        .filter_map(|i| items.get(i).and_then(ManageItem::target))
        .collect()
}

/// Every tag in use, the most used first: the suggestions of the form.
pub(crate) fn known_tags(items: &[ManageItem]) -> Vec<String> {
    tangram_config::tags_by_use(items.iter().map(|it| it.entry.tags.as_slice()))
}

/// Indices of the items matching `filter`: a `#word` is a tag prefix (several: any of them); every other word
/// must occur in the name, the detail, the chip text or a tag (ignoring case).
pub(crate) fn filter(
    items: &[ManageItem],
    filter: &str,
    chip: impl Fn(&ManageItem) -> String,
) -> Vec<usize> {
    let query = TagQuery::parse(filter);
    let words: Vec<String> = query
        .rest
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            if !query.matches_tags(&it.entry.tags) {
                return false;
            }
            if words.is_empty() {
                return true;
            }
            // The texts as shown in the current language.
            let hay = format!(
                "{} {} {} {}",
                it.entry.name,
                it.detail.resolve(),
                chip(it),
                tangram_config::tags_text(&it.entry.tags)
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;
