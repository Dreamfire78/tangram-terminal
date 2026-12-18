//! Tags of connections: normalising what a person types, and the `#tag` filter of the connection lists.
//!
//! A tag is a word without spaces and without a leading `#`. Case is ignored when tags are compared; a tag is
//! shown as it was typed first. Pure functions, so every list (Alt+G, "Verwalten", the status bar popup) filters
//! the same way.

/// Splits what was typed in a tag field (separated by spaces or commas; a leading `#` per tag is allowed) into
/// tags: empty ones dropped, duplicates (ignoring case) dropped, the first spelling kept.
pub fn normalize_tags(input: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in input.split(|c: char| c.is_whitespace() || c == ',') {
        let tag = word.trim_start_matches('#');
        if tag.is_empty() || out.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            continue;
        }
        out.push(tag.to_owned());
    }
    out
}

/// The tags as typed in the field of the editor (separated by a space).
pub fn tags_text(tags: &[String]) -> String {
    tags.join(" ")
}

/// A search text split into its tag filters and the remaining search words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagQuery {
    /// The `#word` parts without `#`, lower case. A connection matches if it has a tag that starts with any
    /// of them (OR). Empty: no tag filter.
    pub prefixes: Vec<String>,
    /// The other words, joined by one space, in the original case.
    pub rest: String,
}

impl TagQuery {
    /// Splits `query` at whitespace: a word that starts with `#` and has more characters is a tag filter
    /// (prefix); a single `#` filters nothing and is dropped; everything else stays in `rest`.
    pub fn parse(query: &str) -> Self {
        let mut prefixes: Vec<String> = Vec::new();
        let mut rest: Vec<&str> = Vec::new();
        for word in query.split_whitespace() {
            match word.strip_prefix('#') {
                Some("") => {}
                Some(p) => {
                    let p = p.to_lowercase();
                    if !prefixes.contains(&p) {
                        prefixes.push(p);
                    }
                }
                None => rest.push(word),
            }
        }
        Self {
            prefixes,
            rest: rest.join(" "),
        }
    }

    /// Whether a tag filter is set.
    pub fn has_tags(&self) -> bool {
        !self.prefixes.is_empty()
    }

    /// Whether a connection with `tags` passes the tag filter (always, without a filter).
    pub fn matches_tags(&self, tags: &[String]) -> bool {
        !self.has_tags()
            || tags.iter().any(|t| {
                let t = t.to_lowercase();
                self.prefixes.iter().any(|p| t.starts_with(p.as_str()))
            })
    }
}

/// The field text after a click on suggestion `tag`: it replaces the word typed last and a space follows, so the
/// next tag can be typed at once.
pub fn complete_tag(field: &str, tag: &str) -> String {
    let keep = field
        .rfind(|c: char| c.is_whitespace() || c == ',')
        .map_or(0, |i| {
            i + field[i..].chars().next().map_or(1, char::len_utf8)
        });
    format!("{}{} ", &field[..keep], tag)
}

/// Every tag in use (first spelling wins, ignoring case), sorted ignoring case: the suggestions of the editor
/// and the sections of the list.
pub fn known_tags<'a>(lists: impl IntoIterator<Item = &'a [String]>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tags in lists {
        for t in tags {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
                out.push(t.clone());
            }
        }
    }
    out.sort_by_cached_key(|t| (t.to_lowercase(), t.clone()));
    out
}

/// The suggestions for the tag being typed (the text after the last separator of the field): known tags that
/// start with it (ignoring case), are not it already and are not yet in the field.
pub fn tag_suggestions(known: &[String], field: &str, max: usize) -> Vec<String> {
    let typed_all = normalize_tags(field);
    let current = field
        .rsplit(|c: char| c.is_whitespace() || c == ',')
        .next()
        .unwrap_or("")
        .trim_start_matches('#')
        .to_lowercase();
    // The word being typed is not "already in the field" yet.
    let done: &[String] = if current.is_empty() {
        &typed_all
    } else {
        typed_all.split_last().map_or(&[][..], |(_, d)| d)
    };
    known
        .iter()
        .filter(|k| {
            let l = k.to_lowercase();
            l.starts_with(&current)
                && l != current
                && !done.iter().any(|d| d.eq_ignore_ascii_case(k))
        })
        .take(max)
        .cloned()
        .collect()
}

/// Every tag in use (first spelling wins, ignoring case), the most used first (ties sorted like
/// [`known_tags`]): the suggestions while typing tags, so the common ones come first.
pub fn tags_by_use<'a>(lists: impl IntoIterator<Item = &'a [String]>) -> Vec<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for tags in lists {
        // A tag twice in one list (other spelling) counts once for it.
        let mut seen: Vec<&String> = Vec::new();
        for t in tags {
            if seen.iter().any(|s| s.eq_ignore_ascii_case(t)) {
                continue;
            }
            seen.push(t);
            match counts.iter_mut().find(|(c, _)| c.eq_ignore_ascii_case(t)) {
                Some((_, n)) => *n += 1,
                None => counts.push((t.clone(), 1)),
            }
        }
    }
    counts.sort_by_cached_key(|(t, n)| (std::cmp::Reverse(*n), t.to_lowercase(), t.clone()));
    counts.into_iter().map(|(t, _)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn tags_by_use_puts_the_common_ones_first() {
        let a = v(&["db", "prod"]);
        let b = v(&["web", "Prod"]);
        let c = v(&["web", "prod", "lab"]);
        let d: Vec<String> = Vec::new();
        let k = tags_by_use([a.as_slice(), b.as_slice(), c.as_slice(), d.as_slice()]);
        assert_eq!(k, v(&["prod", "web", "db", "lab"]));
    }

    #[test]
    fn normalize_splits_dedups_and_strips_hash() {
        assert_eq!(normalize_tags("a, b  #c,,A"), v(&["a", "b", "c"]));
        assert_eq!(normalize_tags(" # , "), Vec::<String>::new());
        assert_eq!(normalize_tags("Prod prod"), v(&["Prod"]));
    }

    #[test]
    fn query_splits_tag_filters_from_words() {
        let q = TagQuery::parse("#Prod web #te #");
        assert_eq!(q.prefixes, v(&["prod", "te"]));
        assert_eq!(q.rest, "web");
        let q = TagQuery::parse("  #  ");
        assert!(!q.has_tags());
        assert_eq!(q.rest, "");
    }

    #[test]
    fn tags_match_by_prefix_with_or() {
        let q = TagQuery::parse("#pr #te");
        assert!(q.matches_tags(&v(&["Production"])));
        assert!(q.matches_tags(&v(&["x", "test"])));
        assert!(!q.matches_tags(&v(&["dev"])));
        assert!(!q.matches_tags(&[]));
        assert!(TagQuery::parse("web").matches_tags(&[]));
    }

    #[test]
    fn known_tags_are_unique_and_sorted() {
        let a = v(&["prod", "Web"]);
        let b = v(&["PROD", "api"]);
        let k = known_tags([a.as_slice(), b.as_slice()]);
        assert_eq!(k, v(&["api", "prod", "Web"]));
    }

    #[test]
    fn a_clicked_suggestion_replaces_the_word_typed_last() {
        assert_eq!(complete_tag("web pr", "prod"), "web prod ");
        assert_eq!(complete_tag("a,pr", "prod"), "a,prod ");
        assert_eq!(complete_tag("pr", "prod"), "prod ");
        assert_eq!(complete_tag("web ", "prod"), "web prod ");
        assert_eq!(complete_tag("", "prod"), "prod ");
    }

    #[test]
    fn suggestions_complete_the_word_being_typed() {
        let k = v(&["api", "prod", "production", "web"]);
        assert_eq!(tag_suggestions(&k, "web pr", 5), v(&["prod", "production"]));
        assert_eq!(tag_suggestions(&k, "prod", 5), v(&["production"]));
        assert_eq!(
            tag_suggestions(&k, "prod ", 5),
            v(&["api", "production", "web"])
        );
        assert_eq!(tag_suggestions(&k, "", 2), v(&["api", "prod"]));
    }
}
