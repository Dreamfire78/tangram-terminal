//! Builds the egui fonts: two bundled font sets plus system fonts from disk
//! (nothing is downloaded).
//!
//! Bundled: Hack Nerd Font Mono (the default terminal font, four faces) and Font Awesome Free
//! (Solid and Brands, see `icons.rs`).
//!
//! Terminal: the family from `terminal.font_family` (the bundled family or one found via the
//! Windows font registry, `HKLM`/`HKCU\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts`,
//! family name -> file), falling back to the bundled font, then Cascadia Mono and Consolas.
//! Fallbacks for symbols, emoji and CJK are appended to every family. Missing files are
//! skipped; with no font at all egui draws placeholder boxes instead of crashing.

#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{FontData, FontDefinitions, FontFamily};

use tangram_i18n::{Text, t};

use crate::fontfallback;
use crate::icons;

/// Family names for the terminal faces (regular is `FontFamily::Monospace`).
pub const MONO_BOLD: &str = "mono-bold";
pub const MONO_ITALIC: &str = "mono-italic";
pub const MONO_BOLD_ITALIC: &str = "mono-bold-italic";

/// The egui family of a face: the terminal font (`slot` `None`) or the own font of a
/// connection (`connections.toml`, `font_family`), loaded as extra font number `slot`.
pub fn family(slot: Option<u8>, style: Style) -> FontFamily {
    match (slot, style) {
        (None, Style::Regular) => FontFamily::Monospace,
        (None, Style::Bold) => FontFamily::Name(MONO_BOLD.into()),
        (None, Style::Italic) => FontFamily::Name(MONO_ITALIC.into()),
        (None, Style::BoldItalic) => FontFamily::Name(MONO_BOLD_ITALIC.into()),
        (Some(i), s) => FontFamily::Name(conn_family(i, s).into()),
    }
}

/// Name of the egui family of extra font `slot`.
pub fn conn_family(slot: u8, style: Style) -> String {
    let s = match style {
        Style::Regular => "regular",
        Style::Bold => "bold",
        Style::Italic => "italic",
        Style::BoldItalic => "bold-italic",
    };
    format!("conn{slot}-{s}")
}

/// Name of the bundled terminal family (also the default of `terminal.font_family`).
pub const BUNDLED_FAMILY: &str = "Hack Nerd Font Mono";

const HACK_REGULAR: &[u8] =
    include_bytes!("../../assets/fonts/hack-nerd-font/HackNerdFontMono-Regular.ttf");
const HACK_BOLD: &[u8] =
    include_bytes!("../../assets/fonts/hack-nerd-font/HackNerdFontMono-Bold.ttf");
const HACK_ITALIC: &[u8] =
    include_bytes!("../../assets/fonts/hack-nerd-font/HackNerdFontMono-Italic.ttf");
const HACK_BOLD_ITALIC: &[u8] =
    include_bytes!("../../assets/fonts/hack-nerd-font/HackNerdFontMono-BoldItalic.ttf");
/// egui family of the bold UI font (titles in the settings tab); the regular UI font if there is
/// no bold face.
pub(crate) const UI_BOLD: &str = "ui-bold";
const FA_SOLID: &[u8] = include_bytes!("../../assets/fonts/font-awesome/fa-solid-900.otf");
const FA_BRANDS: &[u8] = include_bytes!("../../assets/fonts/font-awesome/fa-brands-400.otf");

/// Whether `family` is the bundled family (case-insensitive); it is used even if installed.
pub fn is_bundled(family: &str) -> bool {
    family.trim().eq_ignore_ascii_case(BUNDLED_FAMILY)
}

/// Families tried after the configured one that is not available (in this order).
const FALLBACK_FAMILIES: &[&str] = &[BUNDLED_FAMILY, "Consolas", "Cascadia Mono"];

/// The four faces (regular, bold, italic, bold italic) of a family that were found; `None` if
/// there is no regular face.
type Faces = [Option<FontData>; 4];

fn load_family(installed: &[(String, PathBuf)], family: &str) -> Option<Faces> {
    if is_bundled(family) {
        return Some([
            Some(FontData::from_static(HACK_REGULAR)),
            Some(FontData::from_static(HACK_BOLD)),
            Some(FontData::from_static(HACK_ITALIC)),
            Some(FontData::from_static(HACK_BOLD_ITALIC)),
        ]);
    }
    let f = find_family(installed, family);
    f.regular.as_ref()?;
    Some([
        f.regular.as_ref().and_then(read),
        f.bold.as_ref().and_then(read),
        f.italic.as_ref().and_then(read),
        f.bold_italic.as_ref().and_then(read),
    ])
    .filter(|faces| faces[0].is_some())
}

/// Style of one face of a family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

/// A font file (with the index inside a collection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFile {
    pub path: PathBuf,
    pub index: u32,
}

/// The faces of one family that were found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FamilyFiles {
    pub regular: Option<FontFile>,
    pub bold: Option<FontFile>,
    pub italic: Option<FontFile>,
    pub bold_italic: Option<FontFile>,
}

impl FamilyFiles {
    fn slot(&mut self, style: Style) -> &mut Option<FontFile> {
        match style {
            Style::Regular => &mut self.regular,
            Style::Bold => &mut self.bold,
            Style::Italic => &mut self.italic,
            Style::BoldItalic => &mut self.bold_italic,
        }
    }
}

/// Splits a font registry value name such as `"MS Gothic & MS UI Gothic (TrueType)"` into
/// the face names with their index in the collection.
pub fn registry_faces(value_name: &str) -> Vec<(String, u32)> {
    let mut name = value_name.trim();
    for suffix in [" (TrueType)", " (OpenType)", " (All res)"] {
        if let Some(n) = name.strip_suffix(suffix) {
            name = n;
            break;
        }
    }
    name.split(" & ")
        .enumerate()
        .map(|(i, n)| (n.trim().to_owned(), u32::try_from(i).unwrap_or(0)))
        .filter(|(n, _)| !n.is_empty())
        .collect()
}

/// The style of `face` if it belongs to `family` (case-insensitive), e.g.
/// `("Consolas Bold Italic", "Consolas")` -> `BoldItalic`.
pub fn face_style(face: &str, family: &str) -> Option<Style> {
    let face = face.to_lowercase();
    let family = family.trim().to_lowercase();
    if family.is_empty() {
        return None;
    }
    let rest = face.strip_prefix(&family)?;
    match rest.trim() {
        "" | "regular" | "normal" => Some(Style::Regular),
        "bold" => Some(Style::Bold),
        "italic" | "oblique" | "regular italic" => Some(Style::Italic),
        "bold italic" | "bold oblique" => Some(Style::BoldItalic),
        _ => None,
    }
}

/// Finds the files of `family` in a list of `(registry value name, file)` entries.
pub fn find_family(entries: &[(String, PathBuf)], family: &str) -> FamilyFiles {
    let mut found = FamilyFiles::default();
    for (value_name, file) in entries {
        for (face, index) in registry_faces(value_name) {
            if let Some(style) = face_style(&face, family) {
                let slot = found.slot(style);
                if slot.is_none() {
                    *slot = Some(FontFile {
                        path: file.clone(),
                        index,
                    });
                }
            }
        }
    }
    found
}

/// Directory of the system fonts (Windows; elsewhere the fonts come from the font database, see
/// [`installed_fonts`]).
#[cfg(windows)]
fn system_font_dir() -> PathBuf {
    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(windir).join("Fonts")
}

/// All installed fonts as `(registry value name, absolute file path)`.
#[cfg(windows)]
pub(crate) fn installed_fonts() -> Vec<(String, PathBuf)> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let dir = system_font_dir();
    let mut out = Vec::new();
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for (name, data) in
            registry::string_values(root, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts")
        {
            let p = PathBuf::from(&data);
            let path = if p.is_absolute() { p } else { dir.join(p) };
            out.push((name, path));
        }
    }
    out
}

/// All installed fonts as `(value name, absolute file path)` in the form of the Windows registry (see
/// [`registry_faces`]), from the same places fontconfig looks at: the folders of `/etc/fonts/fonts.conf` and
/// its includes, the user's `~/.local/share/fonts` and `~/.fonts`, read by `fontdb` (pure Rust, no libfontconfig).
/// Found once per run, on first use.
#[cfg(not(windows))]
pub(crate) fn installed_fonts() -> Vec<(String, PathBuf)> {
    static INSTALLED: std::sync::OnceLock<Vec<(String, PathBuf)>> = std::sync::OnceLock::new();
    INSTALLED
        .get_or_init(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            let faces = db.faces().filter_map(|f| {
                let path = match &f.source {
                    fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => p.clone(),
                    fontdb::Source::Binary(_) => return None,
                };
                Some(FaceDesc {
                    path,
                    index: f.index,
                    family: f.families.first()?.0.clone(),
                    weight: f.weight.0,
                    italic: f.style == fontdb::Style::Italic,
                    oblique: f.style == fontdb::Style::Oblique,
                })
            });
            entries_from_faces(faces)
        })
        .clone()
}

/// A face as the font database describes it.
#[cfg_attr(windows, allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) struct FaceDesc {
    pub path: PathBuf,
    /// Index inside a collection (0 for a single font).
    pub index: u32,
    pub family: String,
    /// 400 regular, 700 bold, ...
    pub weight: u16,
    pub italic: bool,
    pub oblique: bool,
}

/// The name of a face as the Windows registry would list it: family plus the style words
/// ([`face_style`] and `family_of_face` take them apart again). Weights other than regular and bold keep their
/// own word, so a Light face never counts as the regular face of its family.
#[cfg_attr(windows, allow(dead_code))]
fn face_name(f: &FaceDesc) -> String {
    let weight = match f.weight {
        0..=149 => " Thin",
        150..=249 => " ExtraLight",
        250..=349 => " Light",
        350..=449 => "",
        450..=549 => " Medium",
        550..=649 => " SemiBold",
        650..=749 => " Bold",
        750..=849 => " ExtraBold",
        _ => " Black",
    };
    let slant = if f.italic {
        " Italic"
    } else if f.oblique {
        " Oblique"
    } else {
        ""
    };
    // The registry separates the faces of a collection with " & ".
    format!("{}{weight}{slant}", f.family.replace(" & ", " and "))
}

/// One entry per font file: the names of its faces by index, joined with " & " (a gap keeps the index of the
/// faces behind it).
#[cfg_attr(windows, allow(dead_code))]
fn entries_from_faces(faces: impl IntoIterator<Item = FaceDesc>) -> Vec<(String, PathBuf)> {
    let mut by_file: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for f in faces {
        let at = match by_file.iter().position(|(p, _)| *p == f.path) {
            Some(i) => i,
            None => {
                by_file.push((f.path.clone(), Vec::new()));
                by_file.len() - 1
            }
        };
        let names = &mut by_file[at].1;
        let index = f.index as usize;
        // A corrupt file must not make a huge list.
        if index > 1024 {
            continue;
        }
        if names.len() <= index {
            names.resize(index + 1, String::new());
        }
        names[index] = face_name(&f);
    }
    by_file
        .into_iter()
        .map(|(path, names)| (names.join(" & "), path))
        .collect()
}

/// The regular face of each wanted family that is installed, in the order of `wanted`; with `all == false` only
/// the first one found.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn find_families(
    installed: &[(String, PathBuf)],
    wanted: &[&str],
    all: bool,
) -> Vec<FontFile> {
    let mut out = Vec::new();
    for name in wanted {
        if let Some(file) = find_family(installed, name).regular
            && !out.contains(&file)
        {
            out.push(file);
            if !all {
                break;
            }
        }
    }
    out
}

#[cfg(windows)]
mod registry {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// All string values of `root\subkey` as `(name, data)`. Errors give an empty list.
    pub fn string_values(root: HKEY, subkey: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let path = wide(subkey);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `path` is a NUL-terminated UTF-16 string that outlives the call; `key` is a
        // valid out pointer.
        let rc = unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut key) };
        if rc != ERROR_SUCCESS {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut name = [0u16; 512];
            let mut name_len = name.len() as u32;
            let mut data = [0u16; 1024];
            let mut data_len = (data.len() * 2) as u32;
            let mut ty = 0u32;
            // SAFETY: all buffers are live locals with their sizes passed alongside (name in
            // characters, data in bytes); `key` was opened above.
            let rc = unsafe {
                RegEnumValueW(
                    key,
                    index,
                    name.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null(),
                    &mut ty,
                    data.as_mut_ptr().cast(),
                    &mut data_len,
                )
            };
            if rc != ERROR_SUCCESS {
                // ERROR_NO_MORE_ITEMS ends the list; ERROR_MORE_DATA (an over-long value)
                // skips the entry.
                if rc == windows_sys::Win32::Foundation::ERROR_MORE_DATA {
                    index += 1;
                    continue;
                }
                break;
            }
            index += 1;
            if ty == REG_SZ || ty == REG_EXPAND_SZ {
                let len = (data_len as usize / 2).min(data.len());
                out.push((from_wide(&name), from_wide(&data[..len])));
            }
        }
        // SAFETY: `key` was opened successfully above and is closed once.
        unsafe { RegCloseKey(key) };
        out
    }
}

/// Reads a font file; `None` if it cannot be read.
fn read(file: &FontFile) -> Option<FontData> {
    let bytes = std::fs::read(&file.path).ok()?;
    Some(FontData::from_blob(Arc::new(bytes), file.index))
}

/// Reads the first existing file of `names` in the system font folder (`name` or
/// `name#index` for collections).
#[cfg(windows)]
fn load_named(dir: &Path, names: &[&str]) -> Option<(String, FontData)> {
    for name in names {
        let (file, index) = match name.split_once('#') {
            Some((f, i)) => (f, i.parse().unwrap_or(0)),
            None => (*name, 0),
        };
        let ff = FontFile {
            path: dir.join(file),
            index,
        };
        if let Some(data) = read(&ff) {
            return Some(((*name).to_owned(), data));
        }
    }
    None
}

/// Windows: the UI font of the system (Segoe UI), regular and bold, added to `defs`.
#[cfg(windows)]
fn system_ui_fonts(defs: &mut FontDefinitions) -> (Option<String>, Option<String>) {
    let dir = system_font_dir();
    (
        add_named(defs, &dir, &["segoeui.ttf"]),
        add_named(defs, &dir, &["segoeuib.ttf"]),
    )
}

/// Elsewhere the interface uses the terminal font (no UI font of its own yet).
#[cfg(not(windows))]
fn system_ui_fonts(_defs: &mut FontDefinitions) -> (Option<String>, Option<String>) {
    (None, None)
}

/// Windows: the first existing file of `names` in `dir`, added to `defs` under its file name.
#[cfg(windows)]
fn add_named(defs: &mut FontDefinitions, dir: &Path, names: &[&str]) -> Option<String> {
    let (name, data) = load_named(dir, names)?;
    defs.font_data.insert(name.clone(), Arc::new(data));
    Some(name)
}

/// The fonts of a substitute group that are installed, added to `defs`: Windows by file name, elsewhere by
/// the family names of `Group::families` (whatever is installed, no fixed folder).
#[cfg(windows)]
fn group_fonts(
    defs: &mut FontDefinitions,
    group: fontfallback::Group,
    _installed: &[(String, PathBuf)],
) -> Vec<String> {
    add_named(defs, &system_font_dir(), group.files())
        .into_iter()
        .collect()
}

#[cfg(not(windows))]
fn group_fonts(
    defs: &mut FontDefinitions,
    group: fontfallback::Group,
    installed: &[(String, PathBuf)],
) -> Vec<String> {
    let mut keys = Vec::new();
    for file in find_families(installed, group.families(), group.takes_all_families()) {
        let Some(data) = read(&file) else {
            continue;
        };
        let key = format!("{}#{}", file.path.display(), file.index);
        defs.font_data.insert(key.clone(), Arc::new(data));
        keys.push(key);
    }
    keys
}

/// Result of [`definitions`].
pub struct Loaded {
    pub defs: FontDefinitions,
    /// Notice if the configured family (or an own font of a connection) was not found.
    pub warning: Option<Text>,
}

/// The warning when the terminal font `family` is not installed: `used` is the substitute, `None` if there is
/// none either.
pub(crate) fn missing_font_warning(family: &str, used: Option<&str>) -> Text {
    match used {
        Some(used) => t::fonts::font_substituted(family, used),
        None => t::fonts::font_missing(FALLBACK_FAMILIES.join(", "), family),
    }
}

/// Builds egui font definitions with `family` as the terminal font and `extra` as the own
/// fonts of connections (extra font `i` = `extra[i]`; a family that is not installed uses the
/// terminal font, with a warning).
pub fn definitions(family: &str, extra: &[String]) -> Loaded {
    // Reading the list of installed fonts is only worth it once a font from it is needed.
    let installed = std::cell::LazyCell::new(installed_fonts);
    let mut defs = FontDefinitions::empty();

    // Terminal faces: the configured family, else the fallbacks.
    let mut chosen: Option<(String, Faces)> = None;
    for fam in std::iter::once(family).chain(FALLBACK_FAMILIES.iter().copied()) {
        if let Some(faces) = load_family(&installed, fam) {
            chosen = Some((fam.to_owned(), faces));
            break;
        }
    }
    let mut warning = match &chosen {
        Some((used, _)) if !used.eq_ignore_ascii_case(family.trim()) => {
            Some(missing_font_warning(family, Some(used)))
        }
        None => Some(missing_font_warning(family, None)),
        _ => None,
    };

    let add = |defs: &mut FontDefinitions, key: &str, data: Option<FontData>| {
        defs.font_data.insert(key.to_owned(), Arc::new(data?));
        Some(key.to_owned())
    };
    // The bundled Hack also backs the interface text (arrows, triangles, ☰ ... that Segoe UI
    // lacks) when the terminal font is another one that may not have them.
    let ui_symbols = match &chosen {
        Some((used, _)) if is_bundled(used) => None,
        _ => add(
            &mut defs,
            "ui-symbols",
            Some(FontData::from_static(HACK_REGULAR)),
        ),
    };
    let (regular, bold, italic, bold_italic) = match chosen {
        Some((_, [r, b, i, bi])) => (
            add(&mut defs, "term-regular", r),
            add(&mut defs, "term-bold", b),
            add(&mut defs, "term-italic", i),
            add(&mut defs, "term-bold-italic", bi),
        ),
        None => (None, None, None, None),
    };

    let (ui, ui_bold) = system_ui_fonts(&mut defs);
    // Substitute fonts for characters the text font lacks: only the groups that were needed
    // so far (loaded lazily, `fontfallback.rs`), in the order of `Group`.
    let fallbacks: Vec<String> = fontfallback::loaded()
        .into_iter()
        .flat_map(|g| group_fonts(&mut defs, g, &installed))
        .collect();

    let chain = |first: &[Option<String>]| -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for f in first.iter().flatten().chain(fallbacks.iter()) {
            if !v.contains(f) {
                v.push(f.clone());
            }
        }
        v
    };
    // Missing bold/italic faces use the regular face (no synthetic styles in egui).
    defs.families
        .insert(FontFamily::Monospace, chain(std::slice::from_ref(&regular)));
    defs.families.insert(
        FontFamily::Name(MONO_BOLD.into()),
        chain(&[bold, regular.clone()]),
    );
    defs.families.insert(
        FontFamily::Name(MONO_ITALIC.into()),
        chain(&[italic.clone(), regular.clone()]),
    );
    defs.families.insert(
        FontFamily::Name(MONO_BOLD_ITALIC.into()),
        chain(&[bold_italic, italic, regular.clone()]),
    );
    defs.families.insert(
        FontFamily::Name(UI_BOLD.into()),
        chain(&[ui_bold, ui.clone(), regular.clone(), ui_symbols.clone()]),
    );
    defs.families.insert(
        FontFamily::Proportional,
        chain(&[ui, regular.clone(), ui_symbols]),
    );

    // Own fonts of connections; without the files they fall back to the terminal font.
    let main = [
        defs.families.get(&FontFamily::Monospace).cloned(),
        defs.families
            .get(&FontFamily::Name(MONO_BOLD.into()))
            .cloned(),
        defs.families
            .get(&FontFamily::Name(MONO_ITALIC.into()))
            .cloned(),
        defs.families
            .get(&FontFamily::Name(MONO_BOLD_ITALIC.into()))
            .cloned(),
    ];
    let styles = [
        Style::Regular,
        Style::Bold,
        Style::Italic,
        Style::BoldItalic,
    ];
    for (i, fam) in extra.iter().enumerate().take(usize::from(u8::MAX)) {
        let slot = i as u8;
        let faces = load_family(&installed, fam);
        if faces.is_none() {
            let w = t::fonts::connection_font_missing(fam);
            warning = Some(match warning {
                Some(old) => t::fonts::sentences(old, w),
                None => w,
            });
        }
        let [fr, fb, fi, fbi] = faces.unwrap_or([None, None, None, None]);
        let key = |s: Style| format!("x{}", conn_family(slot, s));
        let r = add(&mut defs, &key(Style::Regular), fr);
        let b = add(&mut defs, &key(Style::Bold), fb);
        let it = add(&mut defs, &key(Style::Italic), fi);
        let bi = add(&mut defs, &key(Style::BoldItalic), fbi);
        let own = [
            vec![r.clone()],
            vec![b, r.clone()],
            vec![it.clone(), r.clone()],
            vec![bi, it, r.clone()],
        ];
        for (k, style) in styles.iter().enumerate() {
            let list = if r.is_some() {
                chain(&own[k])
            } else {
                main[k].clone().unwrap_or_default()
            };
            defs.families
                .insert(FontFamily::Name(conn_family(slot, *style).into()), list);
        }
    }

    // Font Awesome: only used through `icons.rs`, never as a fallback of the text fonts.
    for (key, bytes) in [
        (icons::FAMILY_SOLID, FA_SOLID),
        (icons::FAMILY_BRANDS, FA_BRANDS),
    ] {
        defs.font_data
            .insert(key.to_owned(), Arc::new(FontData::from_static(bytes)));
        defs.families
            .insert(FontFamily::Name(key.into()), vec![key.to_owned()]);
    }

    Loaded { defs, warning }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_of_faces() {
        assert_eq!(family(None, Style::Regular), FontFamily::Monospace);
        assert_eq!(
            family(None, Style::Bold),
            FontFamily::Name(MONO_BOLD.into())
        );
        assert_eq!(
            family(Some(2), Style::BoldItalic),
            FontFamily::Name("conn2-bold-italic".into())
        );
    }

    #[test]
    fn registry_names_and_collections() {
        assert_eq!(
            registry_faces("Consolas Bold (TrueType)"),
            vec![("Consolas Bold".to_owned(), 0)]
        );
        assert_eq!(
            registry_faces("MS Gothic & MS UI Gothic & MS PGothic (TrueType)"),
            vec![
                ("MS Gothic".to_owned(), 0),
                ("MS UI Gothic".to_owned(), 1),
                ("MS PGothic".to_owned(), 2)
            ]
        );
        assert_eq!(
            registry_faces("NanumGothic-Regular"),
            vec![("NanumGothic-Regular".to_owned(), 0)]
        );
    }

    #[test]
    fn styles_of_a_family() {
        assert_eq!(face_style("Consolas", "consolas"), Some(Style::Regular));
        assert_eq!(
            face_style("Cascadia Mono Regular", "Cascadia Mono"),
            Some(Style::Regular)
        );
        assert_eq!(face_style("Consolas Bold", "Consolas"), Some(Style::Bold));
        assert_eq!(
            face_style("Consolas Italic", "Consolas"),
            Some(Style::Italic)
        );
        assert_eq!(
            face_style("Consolas Bold Italic", "Consolas"),
            Some(Style::BoldItalic)
        );
        // Other weights or other families do not count.
        assert_eq!(face_style("Malgun Gothic SemiLight", "Malgun Gothic"), None);
        assert_eq!(face_style("Cascadia Mono PL", "Cascadia Mono"), None);
        assert_eq!(face_style("Consolas", ""), None);
    }

    #[test]
    fn family_lookup_in_entries() {
        let e = |n: &str, f: &str| (n.to_owned(), PathBuf::from(f));
        let entries = vec![
            e("Consolas (TrueType)", "C:/F/consola.ttf"),
            e("Consolas Bold (TrueType)", "C:/F/consolab.ttf"),
            e("Consolas Italic (TrueType)", "C:/F/consolai.ttf"),
            e("Courier New (TrueType)", "C:/F/cour.ttf"),
            e(
                "Yu Gothic Medium & Yu Gothic UI Regular (TrueType)",
                "C:/F/YuGothM.ttc",
            ),
        ];
        let f = find_family(&entries, "Consolas");
        assert_eq!(
            f.regular.map(|x| x.path),
            Some(PathBuf::from("C:/F/consola.ttf"))
        );
        assert_eq!(
            f.bold.map(|x| x.path),
            Some(PathBuf::from("C:/F/consolab.ttf"))
        );
        assert!(f.bold_italic.is_none());
        let y = find_family(&entries, "Yu Gothic UI");
        assert_eq!(
            y.regular,
            Some(FontFile {
                path: PathBuf::from("C:/F/YuGothM.ttc"),
                index: 1
            })
        );
        assert_eq!(find_family(&entries, "Nope"), FamilyFiles::default());
    }

    fn face(path: &str, index: u32, family: &str, weight: u16, italic: bool) -> FaceDesc {
        FaceDesc {
            path: PathBuf::from(path),
            index,
            family: family.to_owned(),
            weight,
            italic,
            oblique: false,
        }
    }

    #[test]
    fn font_database_faces_become_registry_style_entries() {
        let entries = entries_from_faces([
            face("/f/Mono.ttf", 0, "DejaVu Sans Mono", 400, false),
            face("/f/Mono-Bold.ttf", 0, "DejaVu Sans Mono", 700, false),
            face("/f/Mono-BoldOblique.ttf", 0, "DejaVu Sans Mono", 700, true),
            face("/f/Mono-Light.ttf", 0, "DejaVu Sans Mono", 300, false),
            // A collection with a face that failed to load (index 1 missing).
            face("/f/Gothic.ttc", 0, "Some Gothic", 400, false),
            face("/f/Gothic.ttc", 2, "Some UI Gothic", 400, false),
        ]);
        let f = find_family(&entries, "DejaVu Sans Mono");
        assert_eq!(
            f.regular.map(|x| x.path),
            Some(PathBuf::from("/f/Mono.ttf"))
        );
        assert_eq!(
            f.bold.map(|x| x.path),
            Some(PathBuf::from("/f/Mono-Bold.ttf"))
        );
        assert_eq!(
            f.bold_italic.map(|x| x.path),
            Some(PathBuf::from("/f/Mono-BoldOblique.ttf"))
        );
        // The light face is a family of its own, not the regular one.
        assert_eq!(
            find_family(&entries, "DejaVu Sans Mono Light")
                .regular
                .map(|x| x.path),
            Some(PathBuf::from("/f/Mono-Light.ttf"))
        );
        let ui = find_family(&entries, "Some UI Gothic").regular.unwrap();
        assert_eq!((ui.path, ui.index), (PathBuf::from("/f/Gothic.ttc"), 2));
        assert_eq!(
            find_family(&entries, "Some Gothic").regular.unwrap().index,
            0
        );
    }
}
