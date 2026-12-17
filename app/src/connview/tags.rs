//! Tags of the "Verwalten" list: the rows (connections without a tag first, then one section per tag), the
//! connections of a tag (for "Alle öffnen") and the search with `#tag`.
//!
//! A connection with several tags appears in each of their sections. Pure functions over the list of
//! `ManageItem`s, so they are testable without a window.

use std::collections::BTreeSet;

use tangram_config::TagQuery;

use super::{ManageItem, Target};

/// Open all connections of a tag at once without asking only up to this many. Eight blocks still arrange in a
/// tidy 2 x 4 grid and eight sign-ins at once are what a person can follow; beyond that it is more likely a
/// mistaken click on a big tag than an intention, and it opens that many network connections at the same time.
pub(crate) const OPEN_ALL_ASK_ABOVE: usize = 8;

/// One row of the list of "Verwalten".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MRow {
    /// The section of a tag: its name (as first typed), the connections in it (of those that match the
    /// search) and whether it is folded.
    Tag {
        name: String,
        count: usize,
        folded: bool,
    },
    /// A connection (index into the list of items): `depth` 0 without a tag, 1 below a tag section.
    Entry { idx: usize, depth: usize },
}

#[cfg(test)]
impl MRow {
    pub fn depth(&self) -> usize {
        match self {
            MRow::Tag { .. } => 0,
            MRow::Entry { depth, .. } => *depth,
        }
    }
}

/// The key under which the fold state of a tag is kept (ignoring case).
pub(crate) fn fold_key(tag: &str) -> String {
    tag.to_lowercase()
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

/// The rows of the list: connections without a tag first (in their order), then one section per tag (sorted by
/// name, ignoring case) with its connections. `visible` are the items that match the search. While searching,
/// sections stay open (a fold would hide what was found). `flat`: no sections, every connection once.
pub(crate) fn rows(
    items: &[ManageItem],
    visible: &[usize],
    folded: &BTreeSet<String>,
    query: &TagQuery,
    searching: bool,
    flat: bool,
) -> Vec<MRow> {
    if flat {
        // One flat list: every connection once (its tags are chips in the row), no sections.
        return visible
            .iter()
            .copied()
            .filter(|&i| items.get(i).is_some())
            .map(|idx| MRow::Entry { idx, depth: 0 })
            .collect();
    }
    let mut out: Vec<MRow> = visible
        .iter()
        .copied()
        .filter(|&i| items.get(i).is_some_and(|it| it.entry.tags.is_empty()))
        .map(|idx| MRow::Entry { idx, depth: 0 })
        .collect();
    for tag in section_tags(items, visible, query) {
        let members: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|&i| items.get(i).is_some_and(|it| has_tag(it, &tag)))
            .collect();
        let folded_here = !searching && folded.contains(&fold_key(&tag));
        out.push(MRow::Tag {
            name: tag,
            count: members.len(),
            folded: folded_here,
        });
        if !folded_here {
            out.extend(members.into_iter().map(|idx| MRow::Entry { idx, depth: 1 }));
        }
    }
    out
}

/// The connections with `tag`, in list order (indices into `items`; only those that can be opened).
pub(crate) fn members(items: &[ManageItem], tag: &str) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| has_tag(it, tag) && it.target().is_some())
        .map(|(i, _)| i)
        .collect()
}

/// The targets of [`members`].
pub(crate) fn member_targets(items: &[ManageItem], tag: &str) -> Vec<Target> {
    members(items, tag)
        .into_iter()
        .filter_map(|i| items.get(i).and_then(ManageItem::target))
        .collect()
}

/// Every tag in use, sorted: the suggestions of the form.
pub(crate) fn known_tags(items: &[ManageItem]) -> Vec<String> {
    tangram_config::known_tags(items.iter().map(|it| it.entry.tags.as_slice()))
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
