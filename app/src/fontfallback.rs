//! Substitute fonts for characters the text font lacks: Hangul,
//! CJK, symbols, emoji, ... come from **installed** system fonts; nothing is bundled.
//!
//! Loading is lazy: the system fonts are 2 to 20 MB each, so the start no longer reads them.
//! The terminal painter reports characters outside the usual Latin/box-drawing range
//! ([`note_char`]); once per frame [`process`] asks egui whether the font chain has a glyph
//! for them and, if not, adds the next candidate font of the character's block
//! ([`candidates`]) and rebuilds the fonts (`fonts::definitions` reads [`loaded`]).
//! A character that no candidate covers shows egui's placeholder box.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use eframe::egui::{Context, FontId, ViewportId};

/// A substitute font group (an installed system font, see `Group::files` on Windows and
/// [`Group::families`] elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    Symbols,
    Emoji,
    /// Chinese (also covers Han, kana, full-width forms).
    Cjk,
    /// Japanese (covers most of the enclosed and compatibility CJK blocks).
    Japanese,
    Korean,
}

impl Group {
    /// Windows: candidate files in the system font folder, the first existing one is used
    /// (`name#index` for collections). Order of the groups in the font chain = declaration order above.
    #[cfg(windows)]
    pub fn files(self) -> &'static [&'static str] {
        match self {
            Group::Symbols => &["seguisym.ttf"],
            Group::Emoji => &["seguiemj.ttf"],
            Group::Cjk => &["msyh.ttc#0", "YuGothM.ttc#0", "msgothic.ttc#0"],
            Group::Japanese => &["msgothic.ttc#0", "YuGothM.ttc#0"],
            Group::Korean => &["malgun.ttf"],
        }
    }

    /// Elsewhere (fontconfig/`fontdb` family names, most preferred first): what is installed is used,
    /// there are no fixed folders. Only monochrome fonts: egui cannot draw colour bitmaps (Noto Color Emoji).
    #[cfg_attr(windows, allow(dead_code))]
    pub fn families(self) -> &'static [&'static str] {
        match self {
            Group::Symbols => &[
                "DejaVu Sans",
                "Noto Sans Symbols 2",
                "Noto Sans Symbols",
                "Noto Sans Math",
                "Symbola",
                "FreeSerif",
            ],
            Group::Emoji => &["Noto Emoji", "Noto Sans Emoji", "OpenMoji Black", "Symbola"],
            Group::Cjk => &[
                "Noto Sans CJK SC",
                "Noto Sans SC",
                "Source Han Sans SC",
                "WenQuanYi Micro Hei",
                "WenQuanYi Zen Hei",
                "Droid Sans Fallback",
                "AR PL UMing CN",
                "Noto Sans CJK JP",
            ],
            Group::Japanese => &[
                "Noto Sans CJK JP",
                "Noto Sans JP",
                "Source Han Sans JP",
                "IPAexGothic",
                "IPAGothic",
                "TakaoGothic",
                "VL Gothic",
            ],
            Group::Korean => &[
                "Noto Sans CJK KR",
                "Noto Sans KR",
                "Source Han Sans KR",
                "NanumGothic",
                "UnDotum",
                "Baekmuk Gulim",
            ],
        }
    }

    /// Whether every installed family of [`Group::families`] is used (symbol fonts complement each other:
    /// each covers other blocks) or only the first one found (one CJK font is enough, and they are big).
    #[cfg_attr(windows, allow(dead_code))]
    pub fn takes_all_families(self) -> bool {
        matches!(self, Group::Symbols)
    }
}

/// Unicode ranges (inclusive) and the groups to try for them, most promising first. Coverage
/// of the Windows fonts was checked per block. Characters in no range are
/// served by the text font itself (Latin, box drawing, Powerline, Nerd Font symbols).
const BLOCKS: &[(u32, u32, &[Group])] = &[
    (0x00A9, 0x00AE, &[Group::Symbols]),
    (0x1100, 0x11FF, &[Group::Korean]),
    (0x2100, 0x218F, &[Group::Symbols]),
    (0x2190, 0x21FF, &[Group::Symbols]),
    (0x2200, 0x23FF, &[Group::Symbols, Group::Emoji]),
    (0x2400, 0x24FF, &[Group::Symbols, Group::Japanese]),
    // 0x2500..0x259F (box drawing, blocks) belong to the text font and the box painter.
    (0x25A0, 0x25FF, &[Group::Symbols]),
    (0x2600, 0x27BF, &[Group::Symbols, Group::Emoji]),
    (0x2900, 0x2BFF, &[Group::Symbols, Group::Emoji]),
    (0x2E80, 0x2FDF, &[Group::Cjk]),
    (
        0x3000,
        0x31FF,
        &[Group::Cjk, Group::Japanese, Group::Korean],
    ),
    (
        0x3200,
        0x33FF,
        &[Group::Japanese, Group::Korean, Group::Cjk],
    ),
    (0x3400, 0x4DBF, &[Group::Cjk, Group::Japanese]),
    (0x4E00, 0x9FFF, &[Group::Cjk, Group::Japanese]),
    (0xA960, 0xA97F, &[Group::Korean]),
    (0xAC00, 0xD7FF, &[Group::Korean]),
    (0xF900, 0xFAFF, &[Group::Cjk, Group::Japanese]),
    (0xFE30, 0xFE4F, &[Group::Cjk]),
    (
        0xFF00,
        0xFFEF,
        &[Group::Cjk, Group::Japanese, Group::Korean],
    ),
    (0x1D000, 0x1D7FF, &[Group::Symbols]),
    (0x1F000, 0x1FAFF, &[Group::Emoji, Group::Symbols]),
];

/// The groups worth trying for `c`, most promising first; empty if the text font is expected
/// to serve it.
pub fn candidates(c: char) -> &'static [Group] {
    let u = c as u32;
    if u < 0xA9 {
        return &[];
    }
    BLOCKS
        .iter()
        .find(|(lo, hi, _)| (*lo..=*hi).contains(&u))
        .map_or(&[], |(_, _, g)| g)
}

#[derive(Default)]
struct State {
    /// Groups added to the font chain so far (fonts are rebuilt from this list).
    loaded: Vec<Group>,
    /// Characters already looked at (a character is handled once).
    seen: HashSet<char>,
    /// Characters waiting for a glyph check, with the index of the next candidate to try.
    pending: Vec<(char, usize)>,
    /// A font rebuild was requested and not yet applied (egui applies it next frame).
    rebuilt: bool,
    /// The set of loaded groups changed and the fonts must be rebuilt.
    dirty: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// The egui context, to ask for a frame when a new character was queued (the app may be idle).
static CONTEXT: OnceLock<Context> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

/// Reports a character that is about to be painted. Cheap for the usual characters (a range
/// check without locking); new unusual characters are queued once.
pub fn note_char(c: char) {
    if candidates(c).is_empty() {
        return;
    }
    let queued = with(|s| {
        let new = s.seen.insert(c);
        if new {
            s.pending.push((c, 0));
        }
        new
    });
    if queued && let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

/// [`note_char`] for the unusual characters in the first 64 KB of `text` (file contents and
/// names shown by the views); plain ASCII costs one scan.
pub fn note_text(text: &str) {
    let mut end = text.len().min(64 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = &text[..end];
    if !head.is_ascii() {
        head.chars().filter(|c| !c.is_ascii()).for_each(note_char);
    }
}

/// The groups loaded so far, in chain order.
pub fn loaded() -> Vec<Group> {
    with(|s| {
        let mut v = s.loaded.clone();
        v.sort();
        v
    })
}

/// Whether there is something to do for [`process`] (queued characters, a rebuild to judge).
pub fn busy() -> bool {
    with(|s| s.rebuilt || s.dirty || !s.pending.is_empty())
}

/// Whether the fonts must be rebuilt now because new groups were added (clears the flag).
pub fn take_dirty() -> bool {
    with(|s| std::mem::take(&mut s.dirty))
}

/// Once per frame, after the fonts of the previous change are active: checks the queued
/// characters and adds the next candidate group for each one that still lacks a glyph.
pub fn process(ctx: &Context) {
    CONTEXT.get_or_init(|| ctx.clone());
    let queued: Vec<(char, usize)> = with(|s| {
        if s.rebuilt {
            // The fonts changed this frame or the last one; judge the result next time.
            s.rebuilt = false;
            return Vec::new();
        }
        std::mem::take(&mut s.pending)
    });
    if queued.is_empty() {
        return;
    }
    let id = FontId::monospace(14.0);
    let missing: Vec<(char, usize)> = ctx.fonts_mut(|f| {
        queued
            .into_iter()
            .filter(|(c, _)| !f.has_glyph(&id, *c))
            .collect()
    });
    with(|s| {
        for (c, mut next) in missing {
            let list = candidates(c);
            // Skip groups that are already there (loaded for another character).
            while next < list.len() && s.loaded.contains(&list[next]) {
                next += 1;
            }
            let Some(&g) = list.get(next) else {
                continue; // nothing left to try: placeholder box
            };
            s.loaded.push(g);
            s.dirty = true;
            s.pending.push((c, next + 1));
        }
        if s.dirty {
            s.rebuilt = true;
        }
    });
    if with(|s| s.rebuilt || !s.pending.is_empty()) {
        // Fonts change next frame; the queued characters are judged one frame later.
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usual_characters_need_no_substitute() {
        for c in [
            'a', 'Z', '~', 'ä', 'é', '─', '╭', '█', '\u{e0b0}', '\u{f07b}',
        ] {
            assert!(candidates(c).is_empty(), "{c:?}");
        }
    }

    #[test]
    fn characters_map_to_the_font_that_has_them() {
        // The Kali prompt character: Japanese and Korean fonts have it (Malgun is the only
        // Windows font that does, so Korean must be on the list).
        assert!(candidates('\u{327F}').contains(&Group::Korean));
        assert_eq!(candidates('中'), &[Group::Cjk, Group::Japanese]);
        assert_eq!(candidates('あ')[0], Group::Cjk);
        assert_eq!(candidates('한'), &[Group::Korean]);
        assert_eq!(candidates('✓')[0], Group::Symbols);
        assert_eq!(candidates('😀')[0], Group::Emoji);
        assert_eq!(candidates('→')[0], Group::Symbols);
    }

    #[test]
    fn block_table_is_sorted_and_free_of_overlaps() {
        for w in BLOCKS.windows(2) {
            assert!(w[0].0 < w[1].0, "not sorted: {w:?}");
        }
        for (i, a) in BLOCKS.iter().enumerate() {
            assert!(a.0 <= a.1);
            assert!(!a.2.is_empty());
            for b in &BLOCKS[i + 1..] {
                assert!(a.1 < b.0 || b.1 < a.0, "overlap {a:?} {b:?}");
            }
        }
    }

    const GROUPS: [Group; 5] = [
        Group::Symbols,
        Group::Emoji,
        Group::Cjk,
        Group::Japanese,
        Group::Korean,
    ];

    #[test]
    fn every_group_names_a_file() {
        for g in GROUPS {
            assert!(!g.families().is_empty());
            #[cfg(windows)]
            assert!(!g.files().is_empty());
        }
    }

    #[test]
    fn installed_families_are_chosen_without_fixed_folders() {
        let e = |n: &str, f: &str| (n.to_owned(), std::path::PathBuf::from(f));
        // A machine with the Noto CJK collection (one file, several faces), DejaVu and a variable emoji font.
        let installed = vec![
            e(
                "DejaVu Sans",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            ),
            e("DejaVu Sans Bold", "/x/DejaVuSans-Bold.ttf"),
            e(
                "Noto Sans CJK JP & Noto Sans CJK KR & Noto Sans CJK SC & Noto Sans CJK TC",
                "/opt/fonts/NotoSansCJK-Regular.ttc",
            ),
            e("Noto Emoji", "/home/u/.local/share/fonts/NotoEmoji.ttf"),
            e(
                "Noto Sans Symbols 2",
                "/usr/share/fonts/NotoSansSymbols2.ttf",
            ),
        ];
        let pick = |g: Group| {
            crate::fonts::find_families(&installed, g.families(), g.takes_all_families())
        };
        let cjk = pick(Group::Cjk);
        assert_eq!(cjk.len(), 1);
        assert_eq!(cjk[0].index, 2, "SC is the third face of the collection");
        assert_eq!(pick(Group::Japanese)[0].index, 0);
        assert_eq!(pick(Group::Korean)[0].index, 1);
        // Symbol fonts add up, in the order of preference.
        let symbols: Vec<_> = pick(Group::Symbols).into_iter().map(|f| f.path).collect();
        assert_eq!(symbols.len(), 2);
        assert!(
            symbols[0].ends_with("DejaVuSans.ttf") && symbols[1].ends_with("NotoSansSymbols2.ttf")
        );
        assert_eq!(pick(Group::Emoji).len(), 1);
        // Nothing installed: nothing chosen (the placeholder box stays).
        assert!(crate::fonts::find_families(&[], Group::Cjk.families(), false).is_empty());
    }

    /// The whole flow with a real egui context (system fonts): a missing character is
    /// noticed, the group is added, the rebuilt fonts have the glyph.
    fn frame(ctx: &Context) {
        let mut out = ctx.run_ui(Default::default(), |_| {});
        out.textures_delta.clear();
    }

    #[test]
    fn missing_character_gets_a_substitute_font() {
        let ctx = Context::default();
        let apply = |ctx: &Context| {
            ctx.set_fonts(crate::fonts::definitions("Hack Nerd Font Mono", &[]).defs);
            frame(ctx);
        };
        apply(&ctx);
        let has = |c: char| ctx.fonts_mut(|f| f.has_glyph(&FontId::monospace(14.0), c));
        let c = '\u{327F}';
        if has(c) {
            return; // the text font covers it: nothing to test
        }
        #[cfg(not(windows))]
        {
            // Without any font that has the character installed (a bare container) there is nothing to find.
            let installed = crate::fonts::installed_fonts();
            if candidates(c).iter().all(|g| {
                crate::fonts::find_families(&installed, g.families(), g.takes_all_families())
                    .is_empty()
            }) {
                return;
            }
        }
        note_char(c);
        for _ in 0..6 {
            process(&ctx);
            if take_dirty() {
                apply(&ctx);
            }
            frame(&ctx);
        }
        assert!(has(c), "loaded: {:?}", loaded());
    }
}
