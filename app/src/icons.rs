//! Font Awesome Free icons (Solid and Brands), addressed by name.
//!
//! The fonts are bundled (`assets/fonts/font-awesome`, see `fonts.rs`); the name -> code point
//! table in `icons_data.rs` is generated from the official metadata by `scripts/gen-icons.py`.
//!
//! Names follow the original: `house` is the Solid icon, `solid@house` the same explicitly, `brands@github`
//! a brand icon (without the prefix a brand name is found as well if no Solid icon has it).
//! `regular@name` is accepted and drawn Solid (only Solid and Brands are bundled). A leading
//! `fa-` is ignored. The symbol names of the first Tangram version (`gear`, `chart`, ...) still
//! work, see [`LEGACY`].

use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Painter, Pos2, RichText};

use tangram_i18n::Text;
use tangram_i18n_egui::PainterText;

use crate::icons_data::ICONS;

/// egui family of the Solid font.
pub const FAMILY_SOLID: &str = "fa-solid";
/// egui family of the Brands font.
pub const FAMILY_BRANDS: &str = "fa-brands";

/// Drawn for names that are not known.
pub const FALLBACK: &str = "circle-question";

/// Names used by `widgets.toml` before Font Awesome came along, where they differ from the
/// Font Awesome name (the others are Font Awesome names as well).
const LEGACY: &[(&str, &str)] = &[("command", "angle-right"), ("chart", "chart-simple")];

/// One icon of the bundled fonts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Icon {
    /// Name without prefix.
    pub name: &'static str,
    pub brand: bool,
    pub ch: char,
    terms: &'static str,
}

impl Icon {
    fn from_row(r: &'static (&'static str, bool, u32, &'static str)) -> Option<Self> {
        Some(Self {
            name: r.0,
            brand: r.1,
            ch: char::from_u32(r.2)?,
            terms: r.3,
        })
    }

    /// The name that finds exactly this icon (`github` -> `brands@github`).
    pub fn key(&self) -> String {
        if self.brand {
            format!("brands@{}", self.name)
        } else {
            self.name.to_owned()
        }
    }

    /// The egui font family of this icon.
    pub fn family(&self) -> FontFamily {
        FontFamily::Name(
            if self.brand {
                FAMILY_BRANDS
            } else {
                FAMILY_SOLID
            }
            .into(),
        )
    }

    /// The icon's character (data: a glyph of the icon font).
    pub fn glyph(&self) -> Text {
        Text::data(self.ch.to_string())
    }

    /// Text of the icon with its font, e.g. for a label or button.
    pub fn rich(&self, size: f32) -> RichText {
        tangram_i18n_egui::rich(self.glyph()).font(FontId::new(size, self.family()))
    }
}

/// How many icons there are.
pub fn count() -> usize {
    ICONS.len()
}

/// All icons, Solid first, each part sorted by name.
pub fn all() -> impl Iterator<Item = Icon> {
    ICONS.iter().filter_map(Icon::from_row)
}

fn find(name: &str, brand: bool) -> Option<Icon> {
    ICONS
        .binary_search_by(|r| (r.1, r.0).cmp(&(brand, name)))
        .ok()
        .and_then(|i| Icon::from_row(&ICONS[i]))
}

/// Resolves a name as written in `widgets.toml`; `None` if no icon has it.
pub fn resolve(name: &str) -> Option<Icon> {
    let lower = name.trim().to_lowercase();
    let (style, rest) = match lower.split_once('@') {
        Some((s, r)) => (s.trim(), r.trim()),
        None => ("", lower.as_str()),
    };
    let rest = rest.strip_prefix("fa-").unwrap_or(rest);
    let rest = LEGACY
        .iter()
        .find(|(old, _)| *old == rest)
        .map_or(rest, |(_, new)| *new);
    match style {
        "brands" | "brand" => find(rest, true),
        _ => find(rest, false).or_else(|| find(rest, true)),
    }
}

/// The icon for `name`, or the replacement icon for unknown names.
pub fn resolve_or_fallback(name: &str) -> Icon {
    resolve(name)
        .or_else(|| find(FALLBACK, false))
        .unwrap_or(Icon {
            name: FALLBACK,
            brand: false,
            ch: '?',
            terms: "",
        })
}

/// Icons matching `query` (case-insensitive, all words must match): names first (exact, prefix,
/// anywhere), then the search terms. An empty query gives no icons.
pub fn search(query: &str, limit: usize) -> Vec<Icon> {
    let q = query.trim().to_lowercase();
    let q = q.rsplit_once('@').map_or(q.as_str(), |(_, r)| r);
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u8, Icon)> = Vec::new();
    for icon in all() {
        let in_name = |w: &&str| icon.name.contains(w);
        let in_terms = |w: &&str| icon.terms.contains(w);
        let rank = if icon.name == q {
            0
        } else if icon.name.starts_with(q) {
            1
        } else if words.iter().all(in_name) {
            2
        } else if words.iter().all(|w| in_name(w) || in_terms(w)) {
            3
        } else {
            continue;
        };
        scored.push((rank, icon));
    }
    scored.sort_by_key(|(r, i)| (*r, i.name.len()));
    scored.into_iter().take(limit).map(|(_, i)| i).collect()
}

/// A label with the icon `name` in front of `text` (for buttons and menu entries): one layout
/// job with the icon in its own font and the text in the normal proportional font.
pub fn with_text(name: &str, text: &Text, size: f32, color: Color32) -> egui::text::LayoutJob {
    let icon = resolve_or_fallback(name);
    let mut job = egui::text::LayoutJob::default();
    tangram_i18n_egui::append(
        &mut job,
        icon.glyph(),
        0.0,
        egui::text::TextFormat::simple(FontId::new(size, icon.family()), color),
    );
    tangram_i18n_egui::append(
        &mut job,
        text,
        size * 0.55,
        egui::text::TextFormat::simple(FontId::proportional(size), color),
    );
    job
}

/// Draws icon `name` centered at `center`, `size` points high.
pub fn paint(p: &Painter, name: &str, center: Pos2, size: f32, color: Color32) {
    let icon = resolve_or_fallback(name);
    p.text_t(
        center,
        Align2::CENTER_CENTER,
        icon.glyph(),
        FontId::new(size, icon.family()),
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_complete() {
        assert!(count() > 1500, "{}", count());
        assert!(
            ICONS
                .windows(2)
                .all(|w| (w[0].1, w[0].0) < (w[1].1, w[1].0))
        );
        assert!(ICONS.iter().all(|r| char::from_u32(r.2).is_some()));
    }

    #[test]
    fn resolves_names() {
        assert_eq!(resolve("terminal").map(|i| i.ch), Some('\u{f120}'));
        assert_eq!(resolve("  Server ").map(|i| i.name), Some("server"));
        assert_eq!(resolve("fa-house"), resolve("house"));
        assert_eq!(resolve("solid@house"), resolve("house"));
        assert_eq!(resolve("regular@house"), resolve("house"));
        assert!(resolve("nope-not-there").is_none());
        let gh = resolve("brands@github");
        assert!(gh.is_some_and(|i| i.brand && i.key() == "brands@github"));
        // a brand name without prefix still finds the brand
        assert_eq!(resolve("github"), gh);
        // a brand prefix does not find Solid icons
        assert!(resolve("brands@house").is_none());
    }

    #[test]
    fn old_names_still_work() {
        for old in [
            "terminal", "server", "command", "gear", "plug", "folder", "chart", "list", "star",
            "bolt", "globe", "code",
        ] {
            assert!(resolve(old).is_some(), "{old}");
        }
        assert_eq!(resolve("command").map(|i| i.name), Some("angle-right"));
        assert_eq!(resolve("chart").map(|i| i.name), Some("chart-simple"));
    }

    #[test]
    fn unknown_names_get_the_replacement() {
        let i = resolve_or_fallback("nope-not-there");
        assert_eq!(i.name, FALLBACK);
        assert!(resolve(FALLBACK).is_some());
    }

    #[test]
    fn search_ranks_names_before_terms() {
        let r = search("serv", 50);
        assert_eq!(r.first().map(|i| i.name), Some("server"));
        assert!(search("", 10).is_empty());
        // "shell" is only a search term of the terminal icon
        assert!(search("shell", 200).iter().any(|i| i.name == "terminal"));
        // all words must match
        assert!(search("terminal zzzzqq", 10).is_empty());
        assert_eq!(
            search("brands@github", 3).first().map(|i| i.name),
            Some("github")
        );
        assert_eq!(search("house", 1).len(), 1);
    }
}
