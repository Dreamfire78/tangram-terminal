//! Colour schemes: built-in ones and user files in `themes/<Name>.toml`.
//!
//! File format (all colours as `#rrggbb`):
//!
//! ```toml
//! foreground = "#cccccc"
//! background = "#0c0c0c"
//! cursor = "#ffffff"              # optional, default: foreground
//! selection_background = "#264f78" # optional, default: foreground mixed into background
//! ansi = [ ... 16 colours: black, red, green, yellow, blue, magenta, cyan, white,
//!          then the 8 bright variants in the same order ... ]
//! ```

use std::path::Path;

use serde::Deserialize;

use tangram_i18n::Text;
use tangram_i18n::t::config_theme as m;

use crate::edit::{save_error, write_atomic};
use crate::error::{ConfigIssue, find_key_line, line_col, read_file};
use crate::paths::Paths;

/// An RGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    /// Red, 0..=255.
    pub r: u8,
    /// Green, 0..=255.
    pub g: u8,
    /// Blue, 0..=255.
    pub b: u8,
}

/// The value of exactly `n` ASCII hex digits (`n` <= 8). Unlike `from_str_radix`, a sign (`+`) is not accepted.
pub(crate) fn hex_digits(h: &str, n: usize) -> Option<u32> {
    if h.len() != n || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(h, 16).ok()
}

impl Rgb {
    /// From `0xRRGGBB`.
    pub const fn from_u32(v: u32) -> Self {
        Self {
            r: (v >> 16) as u8,
            g: (v >> 8) as u8,
            b: v as u8,
        }
    }

    /// Parses `#rrggbb` (also `#rgb`).
    pub fn from_hex(s: &str) -> Option<Self> {
        let h = s.trim().strip_prefix('#')?;
        match h.len() {
            6 => {
                let v = hex_digits(h, 6)?;
                Some(Self::from_u32(v))
            }
            3 => {
                let v = hex_digits(h, 3)?;
                let d = |shift: u32| (((v >> shift) & 0xF) * 17) as u8;
                Some(Self {
                    r: d(8),
                    g: d(4),
                    b: d(0),
                })
            }
            _ => None,
        }
    }

    /// `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Mixes `other` into `self`; `t` = 0.0 gives `self`, 1.0 gives `other`.
    pub fn mix(self, other: Self, t: f32) -> Self {
        let m = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        Self {
            r: m(self.r, other.r),
            g: m(self.g, other.g),
            b: m(self.b, other.b),
        }
    }
}

/// A colour scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Name of the scheme.
    pub name: String,
    /// Default text colour.
    pub foreground: Rgb,
    /// Default background colour.
    pub background: Rgb,
    /// Colour of the cursor.
    pub cursor: Rgb,
    /// Background of selected text.
    pub selection_background: Rgb,
    /// Colours 0-7 (normal) and 8-15 (bright).
    pub ansi: [Rgb; 16],
}

#[derive(Deserialize)]
struct ThemeFile {
    foreground: String,
    background: String,
    cursor: Option<String>,
    selection_background: Option<String>,
    ansi: Vec<String>,
}

const THEME_KEYS: &[&str] = &[
    "foreground",
    "background",
    "cursor",
    "selection_background",
    "ansi",
];

impl Theme {
    /// Parses a theme file. `name` is the file name without extension.
    pub fn parse(
        name: &str,
        src: &str,
        file: &Path,
        warnings: &mut Vec<ConfigIssue>,
    ) -> Result<Self, ConfigIssue> {
        let f: ThemeFile = toml::from_str(src).map_err(|e| {
            let (line, column) = e.span().map_or((None, None), |s| {
                let (l, c) = line_col(src, s.start);
                (Some(l), Some(c))
            });
            ConfigIssue {
                file: file.to_path_buf(),
                line,
                column,
                message: m::invalid_file(e.message()),
            }
        })?;
        let color = |key: &str, v: &str| {
            Rgb::from_hex(v).ok_or_else(|| {
                ConfigIssue::at_line(file, find_key_line(src, &[key]), m::bad_color(v))
            })
        };
        let foreground = color("foreground", &f.foreground)?;
        let background = color("background", &f.background)?;
        let cursor = match &f.cursor {
            Some(v) => color("cursor", v)?,
            None => foreground,
        };
        let selection_background = match &f.selection_background {
            Some(v) => color("selection_background", v)?,
            None => background.mix(foreground, 0.25),
        };
        if f.ansi.len() != 16 {
            return Err(ConfigIssue::at_line(
                file,
                find_key_line(src, &["ansi"]),
                m::ansi_count(f.ansi.len()),
            ));
        }
        let mut ansi = [Rgb::from_u32(0); 16];
        for (slot, v) in ansi.iter_mut().zip(&f.ansi) {
            *slot = color("ansi", v)?;
        }
        if let Ok(table) = src.parse::<toml::Table>() {
            for k in table.keys().filter(|k| !THEME_KEYS.contains(&k.as_str())) {
                warnings.push(ConfigIssue::at_line(
                    file,
                    find_key_line(src, &[k]),
                    m::unknown_key(k),
                ));
            }
        }
        Ok(Self {
            name: name.to_string(),
            foreground,
            background,
            cursor,
            selection_background,
            ansi,
        })
    }

    /// A copy of this theme under a new name (to edit a built-in scheme, save the copy with
    /// [`save_theme`]).
    pub fn copy_as(&self, new_name: &str) -> Self {
        Self {
            name: new_name.trim().to_string(),
            ..self.clone()
        }
    }

    /// Serialises the theme in the file format (all keys written).
    pub fn to_toml(&self) -> String {
        let ansi: Vec<String> = self
            .ansi
            .iter()
            .map(|c| format!("\"{}\"", c.to_hex()))
            .collect();
        format!(
            "foreground = \"{}\"\nbackground = \"{}\"\ncursor = \"{}\"\nselection_background = \"{}\"\nansi = [\n  {},\n  {},\n]\n",
            self.foreground.to_hex(),
            self.background.to_hex(),
            self.cursor.to_hex(),
            self.selection_background.to_hex(),
            ansi[..8].join(", "),
            ansi[8..].join(", "),
        )
    }
}

fn theme(name: &str, fg: u32, bg: u32, cursor: u32, ansi: [u32; 16]) -> Theme {
    let foreground = Rgb::from_u32(fg);
    let background = Rgb::from_u32(bg);
    Theme {
        name: name.to_string(),
        foreground,
        background,
        cursor: Rgb::from_u32(cursor),
        selection_background: background.mix(foreground, 0.25),
        ansi: ansi.map(Rgb::from_u32),
    }
}

/// The built-in colour schemes. Only colour values; the palettes are the ones commonly used for
/// these well-known schemes (Campbell: Windows Terminal default; One Half: Sonph; Solarized:
/// E. Schoonover; Tango: Tango project; Dracula: Zeno Rocha; Nord: Arctic Ice Studio).
pub fn builtin_themes() -> Vec<Theme> {
    vec![
        theme(
            "Campbell",
            0xcccccc,
            0x0c0c0c,
            0xffffff,
            [
                0x0c0c0c, 0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd, 0xcccccc,
                0x767676, 0xe74856, 0x16c60c, 0xf9f1a5, 0x3b78ff, 0xb4009e, 0x61d6d6, 0xf2f2f2,
            ],
        ),
        theme(
            "One Half Dark",
            0xdcdfe4,
            0x282c34,
            0xffffff,
            [
                0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdfe4,
                0x5a6374, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdfe4,
            ],
        ),
        theme(
            "One Half Light",
            0x383a42,
            0xfafafa,
            0x4f525d,
            [
                0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x0184bc, 0xa626a4, 0x0997b3, 0xfafafa,
                0x4f525d, 0xdf6c75, 0x98c379, 0xe4c07a, 0x61afef, 0xc577dd, 0x56b5c1, 0xffffff,
            ],
        ),
        theme(
            "Solarized Dark",
            0x839496,
            0x002b36,
            0x839496,
            [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
            ],
        ),
        theme(
            "Solarized Light",
            0x657b83,
            0xfdf6e3,
            0x657b83,
            [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
            ],
        ),
        theme(
            "Tango Dark",
            0xd3d7cf,
            0x000000,
            0xd3d7cf,
            [
                0x000000, 0xcc0000, 0x4e9a06, 0xc4a000, 0x3465a4, 0x75507b, 0x06989a, 0xd3d7cf,
                0x555753, 0xef2929, 0x8ae234, 0xfce94f, 0x729fcf, 0xad7fa8, 0x34e2e2, 0xeeeeec,
            ],
        ),
        theme(
            "Dracula",
            0xf8f8f2,
            0x282a36,
            0xf8f8f2,
            [
                0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
                0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
            ],
        ),
        theme(
            "Nord",
            0xd8dee9,
            0x2e3440,
            0xd8dee9,
            [
                0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
                0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
            ],
        ),
    ]
}

/// Built-in plus user colour schemes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeSet {
    themes: Vec<Theme>,
}

impl Default for ThemeSet {
    fn default() -> Self {
        Self {
            themes: builtin_themes(),
        }
    }
}

impl ThemeSet {
    /// Built-in themes only.
    pub fn builtin() -> Self {
        Self::default()
    }

    /// Adds a theme; replaces one with the same name (case-insensitive).
    pub fn insert(&mut self, t: Theme) {
        match self
            .themes
            .iter_mut()
            .find(|o| o.name.eq_ignore_ascii_case(&t.name))
        {
            Some(slot) => *slot = t,
            None => self.themes.push(t),
        }
    }

    /// Looks up a theme by name (case-insensitive).
    pub fn get(&self, name: &str) -> Option<&Theme> {
        self.themes
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name.trim()))
    }

    /// All themes (built-in first, then user themes).
    pub fn iter(&self) -> impl Iterator<Item = &Theme> {
        self.themes.iter()
    }

    /// Names of all themes.
    pub fn names(&self) -> Vec<&str> {
        self.themes.iter().map(|t| t.name.as_str()).collect()
    }

    /// Loads all `*.toml` files from `dir` on top of the built-in themes. A missing folder is
    /// fine; a broken file is an error (the whole reload is rejected, the old config stays).
    pub fn load_dir(dir: &Path, warnings: &mut Vec<ConfigIssue>) -> Result<Self, ConfigIssue> {
        let mut set = Self::builtin();
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Ok(set);
        };
        let mut files: Vec<_> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
            })
            .collect();
        files.sort();
        for path in files {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let src = read_file(&path)?;
            set.insert(Theme::parse(name, &src, &path, warnings)?);
        }
        Ok(set)
    }
}

/// Is `name` one of the built-in colour schemes (case-insensitive)? Those cannot be changed.
pub fn is_builtin_theme(name: &str) -> bool {
    builtin_themes()
        .iter()
        .any(|t| t.name.eq_ignore_ascii_case(name.trim()))
}

const RESERVED_FILE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Checks that a colour scheme name works as a file name (`themes/<Name>.toml`) on all
/// platforms; the error is a text of the UI.
pub fn validate_theme_name(name: &str) -> Result<(), Text> {
    validate_name(name, m::name_of())
}

/// Checks that `name` works as a file name on all platforms; `what` names the thing in the message (a text
/// like "of the color scheme").
pub(crate) fn validate_name(name: &str, what: Text) -> Result<(), Text> {
    if name.trim().is_empty() {
        return Err(m::name_empty(what));
    }
    if name != name.trim() {
        return Err(m::name_spaces(what));
    }
    if name.chars().count() > 64 {
        return Err(m::name_too_long(what));
    }
    if let Some(c) = name
        .chars()
        .find(|c| c.is_control() || "\\/:*?\"<>|".contains(*c))
    {
        return Err(m::name_char(c, what));
    }
    if name.ends_with('.') {
        return Err(m::name_dot(what));
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if RESERVED_FILE_NAMES.contains(&stem.as_str()) {
        return Err(m::name_reserved(name));
    }
    Ok(())
}

fn theme_file(paths: &Paths, name: &str) -> std::path::PathBuf {
    paths.themes_dir().join(format!("{name}.toml"))
}

fn theme_issue(paths: &Paths, msg: Text) -> ConfigIssue {
    ConfigIssue::new(paths.themes_dir(), msg)
}

fn check_changeable(paths: &Paths, name: &str) -> Result<(), ConfigIssue> {
    validate_theme_name(name).map_err(|m| theme_issue(paths, m))?;
    if is_builtin_theme(name) {
        return Err(theme_issue(paths, m::builtin_fixed(name)));
    }
    Ok(())
}

/// Writes the theme to `themes/<Name>.toml` (new file or replacing the one of that name).
/// Built-in schemes cannot be overwritten.
pub fn save_theme(paths: &Paths, theme: &Theme) -> Result<(), ConfigIssue> {
    check_changeable(paths, &theme.name)?;
    let file = theme_file(paths, &theme.name);
    write_atomic(&file, &theme.to_toml()).map_err(|e| save_error(&file, m::what(), &e))
}

/// Deletes `themes/<Name>.toml`; `true` if there was such a file.
pub fn delete_theme(paths: &Paths, name: &str) -> Result<bool, ConfigIssue> {
    check_changeable(paths, name)?;
    let file = theme_file(paths, name);
    if !file.is_file() {
        return Ok(false);
    }
    std::fs::remove_file(&file).map_err(|e| ConfigIssue::new(&file, m::cannot_delete(e)))?;
    Ok(true)
}

/// Renames the user scheme `old` to `new`. Fails if `old` does not exist, is built in, or `new`
/// is taken (a change of upper/lower case only is fine).
pub fn rename_theme(paths: &Paths, old: &str, new: &str) -> Result<(), ConfigIssue> {
    check_changeable(paths, old)?;
    check_changeable(paths, new)?;
    let from = theme_file(paths, old);
    let to = theme_file(paths, new);
    if !from.is_file() {
        return Err(theme_issue(paths, m::not_a_file(old)));
    }
    if !old.eq_ignore_ascii_case(new) && to.exists() {
        return Err(theme_issue(paths, m::exists(new)));
    }
    std::fs::rename(&from, &to).map_err(|e| ConfigIssue::new(&to, m::cannot_rename(e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testutil::TempDir;

    #[test]
    fn hex_parsing() {
        assert_eq!(Rgb::from_hex("#0c0c0c"), Some(Rgb::from_u32(0x0c0c0c)));
        assert_eq!(Rgb::from_hex("#FFF"), Some(Rgb::from_u32(0xffffff)));
        assert_eq!(Rgb::from_hex("0c0c0c"), None);
        assert_eq!(Rgb::from_hex("#12345"), None);
        assert_eq!(Rgb::from_hex("#gg0000"), None);
        assert_eq!(Rgb::from_hex("#äää"), None);
        assert_eq!(Rgb::from_hex("#+1+2+3"), None);
        assert_eq!(Rgb::from_hex("#+12345"), None);
        assert_eq!(Rgb::from_hex("#ggg"), None);
        assert_eq!(Rgb::from_u32(0x12ab9f).to_hex(), "#12ab9f");
    }

    #[test]
    fn builtin_set_has_required_themes() {
        let set = ThemeSet::builtin();
        for n in [
            "Campbell",
            "One Half Dark",
            "One Half Light",
            "Solarized Dark",
            "Solarized Light",
            "Tango Dark",
            "Dracula",
            "Nord",
        ] {
            assert!(set.get(n).is_some(), "{n}");
        }
        assert!(set.get("campbell").is_some());
        assert_eq!(set.names().len(), 8);
    }

    #[test]
    fn theme_file_round_trip() {
        for t in builtin_themes() {
            let mut w = Vec::new();
            let back = Theme::parse(&t.name, &t.to_toml(), Path::new("x.toml"), &mut w).unwrap();
            assert_eq!(back, t);
            assert!(w.is_empty());
        }
    }

    #[test]
    fn optional_keys_get_defaults() {
        let ansi = vec!["\"#000000\""; 16].join(", ");
        let src = format!("foreground = \"#ffffff\"\nbackground = \"#000000\"\nansi = [{ansi}]\n");
        let t = Theme::parse("T", &src, Path::new("T.toml"), &mut Vec::new()).unwrap();
        assert_eq!(t.cursor, t.foreground);
        assert_eq!(t.selection_background, Rgb::from_u32(0x404040));
    }

    #[test]
    fn errors_have_lines() {
        let ansi = vec!["\"#000000\""; 16].join(", ");
        let src = format!("foreground = \"#ffffff\"\nbackground = \"blau\"\nansi = [{ansi}]\n");
        let e = Theme::parse("T", &src, Path::new("T.toml"), &mut Vec::new()).unwrap_err();
        assert_eq!(e.line, Some(2));
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("blau")
        );

        let src = "foreground = \"#ffffff\"\nbackground = \"#000000\"\nansi = [\"#000000\"]\n";
        let e = Theme::parse("T", src, Path::new("T.toml"), &mut Vec::new()).unwrap_err();
        assert_eq!(e.line, Some(3));
        assert!(e.message.resolve_in(tangram_i18n::Lang::De).contains("16"));

        let e =
            Theme::parse("T", "foreground = ", Path::new("T.toml"), &mut Vec::new()).unwrap_err();
        assert_eq!(e.line, Some(1));
    }

    #[test]
    fn unknown_theme_keys_warn() {
        let ansi = vec!["\"#000000\""; 16].join(", ");
        let src =
            format!("foreground = \"#fff\"\nbackground = \"#000\"\nfoo = 1\nansi = [{ansi}]\n");
        let mut w = Vec::new();
        Theme::parse("T", &src, Path::new("T.toml"), &mut w).unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].line, Some(3));
    }

    #[test]
    fn user_files_add_and_override() {
        let dir = TempDir::new("themes");
        let mut mine = builtin_themes().remove(0);
        mine.foreground = Rgb::from_u32(0x123456);
        std::fs::write(dir.0.join("Campbell.toml"), mine.to_toml()).unwrap();
        mine.name = "Mein Theme".into();
        std::fs::write(dir.0.join("Mein Theme.toml"), mine.to_toml()).unwrap();
        std::fs::write(dir.0.join("readme.txt"), "ignored").unwrap();
        let set = ThemeSet::load_dir(&dir.0, &mut Vec::new()).unwrap();
        assert_eq!(set.names().len(), 9);
        assert_eq!(
            set.get("Campbell").unwrap().foreground,
            Rgb::from_u32(0x123456)
        );
        assert!(set.get("mein theme").is_some());
    }

    #[test]
    fn broken_user_file_is_error_missing_dir_is_fine() {
        let dir = TempDir::new("themes-bad");
        std::fs::write(dir.0.join("Kaputt.toml"), "foreground = 5").unwrap();
        let e = ThemeSet::load_dir(&dir.0, &mut Vec::new()).unwrap_err();
        assert!(e.file.ends_with("Kaputt.toml"));
        assert!(ThemeSet::load_dir(&dir.0.join("nope"), &mut Vec::new()).is_ok());
    }
}

#[cfg(test)]
#[path = "theme_edit_tests.rs"]
mod edit_tests;
