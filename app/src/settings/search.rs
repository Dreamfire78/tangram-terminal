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

/// The matching entries, in section order (the order of `items`).
pub(crate) fn filter<'a>(items: &'a [SearchItem], query: &str) -> Vec<&'a SearchItem> {
    let w = words(query);
    items.iter().filter(|i| matches(&w, i)).collect()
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
    fn the_key_finds_in_every_language() {
        let it = items();
        for lang in [Lang::De, Lang::En] {
            assert_eq!(labels(&it, lang, "terminal.font_size").len(), 1, "{lang:?}");
            assert_eq!(labels(&it, lang, "git-bash"), ["Git Bash"], "{lang:?}");
        }
    }
}
