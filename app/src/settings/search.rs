//! The search of the settings tab: one list of searchable entries from all sections, filtered
//! by the words of the query (case-insensitive, every word must occur in label, description,
//! key or section title). Labels and descriptions are texts that are resolved in the language
//! of the moment, so the search finds what the page shows after a change of the language (the
//! key stays the same in every language).

use tangram_config::SettingDef;
use tangram_i18n::Text;

use super::SectionId;

/// What a search hit leads to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    /// A schema setting: the result list shows its row, editable in place.
    Setting(&'static SettingDef),
    /// A keyboard shortcut action (its id): the result list shows its row of the section
    /// "Keyboard shortcuts", fully editable.
    Action(String),
    /// Anything else (shell profile, colour scheme, placeholder): a link to its section.
    Section,
}

/// One searchable entry.
#[derive(Debug, Clone)]
pub(crate) struct SearchItem {
    pub section: SectionId,
    pub label: Text,
    pub description: Text,
    /// Key in `settings.toml` (`terminal.font_size`) or another technical name.
    pub key: String,
    pub target: Target,
}

impl SearchItem {
    /// The entry of a schema setting.
    pub fn setting(section: SectionId, def: &'static SettingDef) -> Self {
        Self {
            section,
            label: super::widgets::setting_label(def),
            description: super::widgets::setting_description(def),
            key: def.key.to_owned(),
            target: Target::Setting(def),
        }
    }

    /// The entry of a shortcut action: its row, editable in place.
    pub fn action(
        section: SectionId,
        action: &str,
        label: Text,
        description: Text,
        key: &str,
    ) -> Self {
        Self {
            section,
            label,
            description,
            key: key.to_owned(),
            target: Target::Action(action.to_owned()),
        }
    }

    /// An entry that links to its section.
    pub fn link(section: SectionId, label: Text, description: Text, key: &str) -> Self {
        Self {
            section,
            label,
            description,
            key: key.to_owned(),
            target: Target::Section,
        }
    }
}

/// Lower-case words of a query; empty for a blank query.
pub(crate) fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// `true` if every word occurs in the label, the description, the key or the section title.
pub(crate) fn matches(words: &[String], item: &SearchItem) -> bool {
    if words.is_empty() {
        return false;
    }
    let hay = format!(
        "{} {} {} {}",
        item.label.resolve(),
        item.description.resolve(),
        item.key,
        item.section.title().resolve()
    )
    .to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// The matching entries, best hits first (see [`filter_keeping`]).
#[cfg(test)]
pub(crate) fn filter<'a>(items: &'a [SearchItem], query: &str) -> Vec<&'a SearchItem> {
    filter_keeping(items, query, &[])
}

/// `true` if `word` occurs in `hay` at the start of a word (after a space, a dot, a dash, …).
fn word_start(hay: &str, word: &str) -> bool {
    hay.match_indices(word).any(|(i, _)| {
        hay[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric())
    })
}

/// How well one word fits an entry (lower is better): at the start of a word in the label, in the title of the
/// section, in the description, or somewhere in the middle of a word.
fn word_rank(word: &str, label: &str, section: &str, description: &str, key: &str) -> u32 {
    if word_start(label, word) {
        0
    } else if word_start(section, word) {
        1
    } else if label.contains(word) {
        2
    } else if word_start(description, word) || word_start(key, word) {
        3
    } else {
        4
    }
}

/// How well the entry fits the whole query: the sum over its words.
fn rank(words: &[String], item: &SearchItem) -> u32 {
    let label = item.label.resolve().to_lowercase();
    let section = item.section.title().resolve().to_lowercase();
    let description = item.description.resolve().to_lowercase();
    let key = item.key.to_lowercase();
    words
        .iter()
        .map(|w| word_rank(w, &label, &section, &description, &key))
        .sum()
}

/// The matching entries plus the shortcut actions in `keep` (hits of this query that stopped matching after the
/// user changed them: the row must not vanish). The entries stay grouped by section: the sections with the best
/// hit come first, inside a section the better hits first; equal ranks keep the order of `items`.
pub(crate) fn filter_keeping<'a>(
    items: &'a [SearchItem],
    query: &str,
    keep: &[String],
) -> Vec<&'a SearchItem> {
    let w = words(query);
    if w.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(&SearchItem, u32)> = items
        .iter()
        .filter(|i| matches(&w, i) || matches!(&i.target, Target::Action(a) if keep.contains(a)))
        .map(|i| (i, rank(&w, i)))
        .collect();
    // Best rank per section, sections in the order of their first hit.
    let mut sections: Vec<(SectionId, u32)> = Vec::new();
    for (i, r) in &hits {
        match sections.iter_mut().find(|(s, _)| *s == i.section) {
            Some((_, best)) => *best = (*best).min(*r),
            None => sections.push((i.section, *r)),
        }
    }
    sections.sort_by_key(|&(_, best)| best);
    let order = |s: SectionId| sections.iter().position(|(x, _)| *x == s).unwrap_or(0);
    hits.sort_by_key(|(i, r)| (order(i.section), *r));
    hits.into_iter().map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use tangram_i18n::{Lang, with_language};

    use super::*;

    fn items() -> Vec<SearchItem> {
        let font = tangram_config::find_setting("terminal.font_size").unwrap();
        let zoom = tangram_config::find_setting("window.zoom").unwrap();
        vec![
            SearchItem::setting(SectionId::Terminal, font),
            SearchItem::setting(SectionId::Window, zoom),
            SearchItem::link(
                SectionId::Shells,
                Text::data("Git Bash"),
                Text::data("bash.exe"),
                "git-bash",
            ),
        ]
    }

    /// The labels of the hits for `query` in language `lang` (the items are built once, as in
    /// the page, where they are rebuilt every frame).
    fn labels(items: &[SearchItem], lang: Lang, query: &str) -> Vec<String> {
        with_language(lang, || {
            filter(items, query)
                .iter()
                .map(|i| i.label.resolve())
                .collect()
        })
    }

    #[test]
    fn blank_query_finds_nothing() {
        assert!(filter(&items(), "  ").is_empty());
    }

    #[test]
    fn matches_label_description_key_and_section_in_german() {
        let it = items();
        let de = |q: &str| labels(&it, Lang::De, q);
        assert_eq!(de("schrift"), ["Schriftgröße"]);
        assert_eq!(de("PUNKT"), ["Schriftgröße"]); // description, any case
        assert_eq!(de("window.zoom"), ["Zoom"]); // key
        assert_eq!(de("fenster"), ["Zoom"]); // section title
        assert_eq!(de("bash"), ["Git Bash"]);
        // every word must match
        assert_eq!(de("schrift punkt"), ["Schriftgröße"]);
        assert!(de("schrift zoom").is_empty());
    }

    #[test]
    fn finds_in_the_current_language_after_a_switch() {
        // The same items, searched in English and German: only the language of the moment counts.
        let it = items();
        assert_eq!(labels(&it, Lang::En, "font size"), ["Font size"]);
        // (the key `terminal.font_size` is found in every language)
        assert_eq!(labels(&it, Lang::De, "font size"), ["Schriftgröße"]);
        assert!(labels(&it, Lang::De, "points").is_empty());
        assert_eq!(labels(&it, Lang::De, "schriftgröße"), ["Schriftgröße"]);
        assert!(labels(&it, Lang::En, "schriftgröße").is_empty());
        assert_eq!(labels(&it, Lang::En, "window"), ["Zoom"]); // section title
    }

    #[test]
    fn a_kept_action_stays_a_hit_while_the_text_is_the_same() {
        let mut it = items();
        it.push(SearchItem::action(
            SectionId::Keybindings,
            "term:find",
            Text::data("Find"),
            Text::data("search"),
            "term:find Ctrl+F",
        ));
        let keep = vec!["term:find".to_owned()];
        assert_eq!(filter_keeping(&it, "ctrl+f", &[]).len(), 1);
        // the shortcut was removed: the key no longer matches, the kept row stays
        it[3].key = "term:find".into();
        assert_eq!(filter_keeping(&it, "ctrl+f", &[]).len(), 0);
        assert_eq!(filter_keeping(&it, "ctrl+f", &keep).len(), 1);
        // a blank query never shows kept rows
        assert!(filter_keeping(&it, " ", &keep).is_empty());
        assert!(matches!(&it[3].target, Target::Action(a) if a == "term:find"));
    }

    #[test]
    fn word_starts_and_labels_come_before_the_middle_of_words() {
        let item = |section, label: &str, description: &str| {
            SearchItem::link(
                section,
                Text::data(label.to_owned()),
                Text::data(description.to_owned()),
                "k",
            )
        };
        let it = vec![
            item(SectionId::Shells, "Standard shell", "the shell to start"),
            item(SectionId::Terminal, "Cursor", "blinks like a shell"),
            item(SectionId::Window, "Hello design", "light"),
            item(SectionId::Window, "Show shelf", "a shelf"),
        ];
        let labels: Vec<String> = filter(&it, "hel")
            .iter()
            .map(|i| i.label.resolve())
            .collect();
        // "Hello design" (start of a word in the label) first, the "shell" and "shelf" labels next, then the
        // description; the Window section stays together.
        assert_eq!(
            labels,
            ["Hello design", "Show shelf", "Standard shell", "Cursor"]
        );
    }

    #[test]
    fn the_key_finds_in_every_language() {
        let it = items();
        for lang in [Lang::De, Lang::En] {
            assert_eq!(labels(&it, lang, "terminal.font_size").len(), 1, "{lang:?}");
            assert_eq!(labels(&it, lang, "git-bash"), ["Git Bash"], "{lang:?}");
        }
    }
}
