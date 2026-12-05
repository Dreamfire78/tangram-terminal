//! Installed monospace font families for the font choice of the settings tab.
//!
//! The list is built once, on a background thread, the first time the settings tab needs it:
//! every installed font file (Windows font registry, see `fonts.rs`) is asked whether it is a
//! fixed-pitch font (`post.isFixedPitch`). Only the table directory and four bytes of each
//! file are read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// The monospace families, loaded in the background.
#[derive(Default)]
pub(crate) struct FontList {
    families: Vec<String>,
    loading: Option<Receiver<Vec<String>>>,
    started: bool,
}

impl FontList {
    /// Starts loading (once); `wake` is called from the thread when the list is ready.
    pub fn request(&mut self, wake: impl Fn() + Send + 'static) {
        if self.started {
            return;
        }
        self.started = true;
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("tangram-font-list".into())
            .spawn(move || {
                let _ = tx.send(monospace_families(&crate::fonts::installed_fonts()));
                wake();
            });
        if spawned.is_ok() {
            self.loading = Some(rx);
        }
    }

    /// Takes the result of the thread when it is there.
    pub fn poll(&mut self) {
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(mut list) => {
                    // The bundled family is always offered, installed or not.
                    if !list.iter().any(|f| crate::fonts::is_bundled(f)) {
                        list.push(crate::fonts::BUNDLED_FAMILY.to_owned());
                        list.sort_by_key(|f| f.to_lowercase());
                    }
                    self.families = list;
                    self.loading = None;
                }
                Err(TryRecvError::Disconnected) => self.loading = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    /// The families found so far (sorted, empty while loading).
    pub fn families(&self) -> &[String] {
        &self.families
    }

    /// Still loading.
    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    /// `Some(false)` if the list is loaded and does not contain `family` (case-insensitive).
    pub fn knows(&self, family: &str) -> Option<bool> {
        if !self.started || self.loading() || self.families.is_empty() {
            return None;
        }
        let f = family.trim();
        Some(self.families.iter().any(|x| x.eq_ignore_ascii_case(f)))
    }
}

/// Style words at the end of a face name that do not make a family of their own.
const STYLE_WORDS: &[&str] = &[
    "regular",
    "normal",
    "bold",
    "italic",
    "oblique",
    "bolditalic",
    "boldoblique",
];

/// The family of a face name (`"Consolas Bold Italic"` -> `"Consolas"`). Faces with other
/// weights (`"Cascadia Mono Light"`) stay families of their own; `fonts.rs` finds them so.
pub(crate) fn family_of_face(face: &str) -> String {
    let mut words: Vec<&str> = face.split_whitespace().collect();
    while words.len() > 1
        && words
            .last()
            .is_some_and(|w| STYLE_WORDS.contains(&w.to_lowercase().as_str()))
    {
        words.pop();
    }
    words.join(" ")
}

/// The fixed-pitch families among `(registry value name, file)` entries, sorted and unique.
pub(crate) fn monospace_families(entries: &[(String, std::path::PathBuf)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (value_name, file) in entries {
        for (face, index) in crate::fonts::registry_faces(value_name) {
            let family = family_of_face(&face);
            if family.is_empty() || out.iter().any(|f| f.eq_ignore_ascii_case(&family)) {
                continue;
            }
            if file_is_text_fixed_pitch(file, index) {
                out.push(family);
            }
        }
    }
    out.sort_by_key(|f| f.to_lowercase());
    out
}

/// Fixed pitch and able to show text (no symbol or dingbat font).
fn file_is_text_fixed_pitch(path: &Path, index: u32) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    is_fixed_pitch(&mut f, index) == Some(true) && has_text_glyphs(&mut f, index) != Some(false)
}

fn read_u32(r: &mut impl Read) -> Option<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).ok()?;
    Some(u32::from_be_bytes(b))
}

fn read_u16(r: &mut impl Read) -> Option<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b).ok()?;
    Some(u16::from_be_bytes(b))
}

/// Finds table `tag` of face `index` of a TrueType/OpenType file or collection: `(offset,
/// length)`. `None` if the data is no such font; `Some(None)` if it has no such table.
fn find_table(r: &mut (impl Read + Seek), index: u32, tag: &[u8; 4]) -> Option<Option<(u64, u32)>> {
    r.seek(SeekFrom::Start(0)).ok()?;
    let ttc = read_u32(r)?;
    let start = if ttc == u32::from_be_bytes(*b"ttcf") {
        let _version = read_u32(r)?;
        let count = read_u32(r)?;
        if index >= count {
            return None;
        }
        r.seek(SeekFrom::Current(i64::from(index) * 4)).ok()?;
        u64::from(read_u32(r)?)
    } else {
        0
    };
    r.seek(SeekFrom::Start(start)).ok()?;
    let version = read_u32(r)?;
    let known = [
        0x0001_0000,
        u32::from_be_bytes(*b"OTTO"),
        u32::from_be_bytes(*b"true"),
    ];
    if !known.contains(&version) {
        return None;
    }
    let tables = read_u16(r)?;
    r.seek(SeekFrom::Start(start + 12)).ok()?;
    for _ in 0..tables {
        let t = read_u32(r)?;
        let _checksum = read_u32(r)?;
        let offset = read_u32(r)?;
        let length = read_u32(r)?;
        if t == u32::from_be_bytes(*tag) {
            return Some(Some((u64::from(offset), length)));
        }
    }
    Some(None)
}

/// `post.isFixedPitch` of face `index` of a TrueType/OpenType file or collection; `None` if the
/// data is no such font.
pub(crate) fn is_fixed_pitch(r: &mut (impl Read + Seek), index: u32) -> Option<bool> {
    let (offset, _) = find_table(r, index, b"post")??;
    // version, italicAngle, underlinePosition + underlineThickness, isFixedPitch
    r.seek(SeekFrom::Start(offset + 12)).ok()?;
    Some(read_u32(r)? != 0)
}

/// Whether a font can show ordinary text, judged by its character map: it needs a Unicode map
/// that has both `A` and `0`. Symbol fonts (Wingdings, Webdings, Marlett: map `(3, 0)`, codes
/// in the private range `F0xx`) and dingbat fonts lack them, so they are not offered as
/// terminal fonts. `None` if the map cannot be judged (then the font is kept).
pub(crate) fn has_text_glyphs(r: &mut (impl Read + Seek), index: u32) -> Option<bool> {
    let (cmap, length) = find_table(r, index, b"cmap")??;
    r.seek(SeekFrom::Start(cmap + 2)).ok()?;
    let n = read_u16(r)?;
    // (rank, offset): prefer full Unicode (3,10), then Unicode platform 0, then BMP (3,1)
    let mut best: Option<(u8, u32)> = None;
    for _ in 0..n {
        let platform = read_u16(r)?;
        let encoding = read_u16(r)?;
        let offset = read_u32(r)?;
        let rank = match (platform, encoding) {
            (3, 10) => 3,
            (0, _) => 2,
            (3, 1) => 1,
            _ => continue,
        };
        if best.is_none_or(|(r, _)| rank > r) {
            best = Some((rank, offset));
        }
    }
    let Some((_, offset)) = best else {
        return Some(false); // no Unicode map at all (symbol or legacy encoding only)
    };
    if offset >= length {
        return None;
    }
    let sub = cmap + u64::from(offset);
    r.seek(SeekFrom::Start(sub)).ok()?;
    let format = read_u16(r)?;
    let mut buf = Vec::new();
    match format {
        4 => {
            let len = read_u16(r)?;
            buf.resize(usize::from(len), 0);
        }
        12 => {
            let _reserved = read_u16(r)?;
            let len = read_u32(r)?;
            if len > 4 << 20 {
                return None;
            }
            buf.resize(len as usize, 0);
        }
        _ => return None,
    }
    r.seek(SeekFrom::Start(sub)).ok()?;
    r.read_exact(&mut buf).ok()?;
    let maps = |cp: u32| {
        if format == 4 {
            format4_maps(&buf, cp)
        } else {
            format12_maps(&buf, cp)
        }
    };
    Some(maps(u32::from('A'))? && maps(u32::from('0'))?)
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
        *b.get(at + 2)?,
        *b.get(at + 3)?,
    ]))
}

/// Whether a cmap format 4 subtable maps `cp` to a glyph (`None` if the table is damaged).
fn format4_maps(b: &[u8], cp: u32) -> Option<bool> {
    let Ok(cp) = u16::try_from(cp) else {
        return Some(false);
    };
    let segs = usize::from(be16(b, 6)?) / 2;
    let ends = 14;
    let starts = ends + 2 * segs + 2;
    let deltas = starts + 2 * segs;
    let ranges = deltas + 2 * segs;
    for i in 0..segs {
        if be16(b, ends + 2 * i)? < cp {
            continue;
        }
        let start = be16(b, starts + 2 * i)?;
        if start > cp {
            return Some(false);
        }
        let delta = be16(b, deltas + 2 * i)?;
        let range = be16(b, ranges + 2 * i)?;
        let gid = if range == 0 {
            cp.wrapping_add(delta)
        } else {
            let at = ranges + 2 * i + usize::from(range) + 2 * usize::from(cp - start);
            match be16(b, at)? {
                0 => 0,
                g => g.wrapping_add(delta),
            }
        };
        return Some(gid != 0);
    }
    Some(false)
}

/// Whether a cmap format 12 subtable maps `cp` to a glyph.
fn format12_maps(b: &[u8], cp: u32) -> Option<bool> {
    let groups = be32(b, 12)? as usize;
    for i in 0..groups {
        let at = 16 + 12 * i;
        let (start, end, gid) = (be32(b, at)?, be32(b, at + 4)?, be32(b, at + 8)?);
        if (start..=end).contains(&cp) {
            return Some(gid + (cp - start) != 0);
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A minimal sfnt with only a `post` table (`fixed` = isFixedPitch).
    fn sfnt(fixed: bool) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(0x0001_0000u32.to_be_bytes());
        v.extend(2u16.to_be_bytes()); // numTables
        v.extend([0u8; 6]); // searchRange, entrySelector, rangeShift
        // table records: "head" (unused), "post"
        let post_at = 12 + 2 * 16;
        v.extend(b"head");
        v.extend([0u8; 4]);
        v.extend(0u32.to_be_bytes());
        v.extend(0u32.to_be_bytes());
        v.extend(b"post");
        v.extend([0u8; 4]);
        v.extend((post_at as u32).to_be_bytes());
        v.extend(32u32.to_be_bytes());
        v.extend(0x0003_0000u32.to_be_bytes()); // post version
        v.extend([0u8; 8]);
        v.extend(u32::from(fixed).to_be_bytes());
        v.extend([0u8; 16]);
        v
    }

    #[test]
    fn reads_is_fixed_pitch() {
        assert_eq!(is_fixed_pitch(&mut Cursor::new(sfnt(true)), 0), Some(true));
        assert_eq!(
            is_fixed_pitch(&mut Cursor::new(sfnt(false)), 0),
            Some(false)
        );
        assert_eq!(
            is_fixed_pitch(&mut Cursor::new(b"MZ\0\0garbage".to_vec()), 0),
            None
        );
        assert_eq!(is_fixed_pitch(&mut Cursor::new(Vec::new()), 0), None);
    }

    #[test]
    fn reads_collections() {
        // ttcf header with two faces: 0 proportional, 1 fixed
        let a = sfnt(false);
        let b = sfnt(true);
        let header = 12 + 2 * 4;
        let mut v = Vec::new();
        v.extend(b"ttcf");
        v.extend(0x0001_0000u32.to_be_bytes());
        v.extend(2u32.to_be_bytes());
        v.extend((header as u32).to_be_bytes());
        v.extend(((header + a.len()) as u32).to_be_bytes());
        // the table offsets inside each face are relative to the file: shift them
        let shift = |mut f: Vec<u8>, by: usize| {
            let at = 12 + 16 + 8;
            let off = u32::from_be_bytes([f[at], f[at + 1], f[at + 2], f[at + 3]]) as usize + by;
            f[at..at + 4].copy_from_slice(&(off as u32).to_be_bytes());
            f
        };
        let a_len = a.len();
        v.extend(shift(a, header));
        v.extend(shift(b, header + a_len));
        assert_eq!(is_fixed_pitch(&mut Cursor::new(v.clone()), 0), Some(false));
        assert_eq!(is_fixed_pitch(&mut Cursor::new(v.clone()), 1), Some(true));
        assert_eq!(is_fixed_pitch(&mut Cursor::new(v), 2), None);
    }

    /// A minimal sfnt with only a `cmap` table with the given records
    /// `(platform, encoding, subtable)`.
    fn sfnt_cmap(records: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
        let mut table = Vec::new();
        table.extend(0u16.to_be_bytes());
        table.extend((records.len() as u16).to_be_bytes());
        let mut off = 4 + 8 * records.len();
        for (p, e, sub) in records {
            table.extend(p.to_be_bytes());
            table.extend(e.to_be_bytes());
            table.extend((off as u32).to_be_bytes());
            off += sub.len();
        }
        for (_, _, sub) in records {
            table.extend(sub);
        }
        let mut v = Vec::new();
        v.extend(0x0001_0000u32.to_be_bytes());
        v.extend(1u16.to_be_bytes());
        v.extend([0u8; 6]);
        v.extend(b"cmap");
        v.extend([0u8; 4]);
        v.extend(28u32.to_be_bytes());
        v.extend((table.len() as u32).to_be_bytes());
        v.extend(table);
        v
    }

    /// A format 4 subtable with one segment `first..=last` (glyph = code + 1) plus the end
    /// segment.
    fn format4(first: u16, last: u16) -> Vec<u8> {
        let mut v = Vec::new();
        for x in [
            4u16, 32, 0, 4, 4, 1, 0, last, 0xFFFF, 0, first, 0xFFFF, 1, 1, 0, 0,
        ] {
            v.extend(x.to_be_bytes());
        }
        v
    }

    #[test]
    fn symbol_fonts_have_no_text_glyphs() {
        let text = sfnt_cmap(&[(3, 1, format4(0x20, 0x7E))]);
        assert_eq!(has_text_glyphs(&mut Cursor::new(text), 0), Some(true));
        // digits only: no `A`
        let digits = sfnt_cmap(&[(3, 1, format4(0x30, 0x39))]);
        assert_eq!(has_text_glyphs(&mut Cursor::new(digits), 0), Some(false));
        // dingbats in the private range, symbol map only (Wingdings, Marlett)
        let symbol = sfnt_cmap(&[(3, 0, format4(0xF020, 0xF0FF))]);
        assert_eq!(has_text_glyphs(&mut Cursor::new(symbol), 0), Some(false));
        // no cmap: cannot tell, keep the font
        assert_eq!(has_text_glyphs(&mut Cursor::new(sfnt(true)), 0), None);
    }

    #[test]
    fn the_bundled_font_has_text_glyphs() {
        let bytes =
            include_bytes!("../../../assets/fonts/hack-nerd-font/HackNerdFontMono-Regular.ttf");
        let mut c = Cursor::new(&bytes[..]);
        assert_eq!(has_text_glyphs(&mut c, 0), Some(true));
        assert_eq!(is_fixed_pitch(&mut c, 0), Some(true));
    }

    #[test]
    fn bundled_family_is_always_listed() {
        let mut l = FontList::default();
        let (tx, rx) = channel();
        tx.send(vec!["Consolas".to_owned()]).unwrap();
        l.loading = Some(rx);
        l.started = true;
        l.poll();
        assert!(
            l.families()
                .iter()
                .any(|f| f == crate::fonts::BUNDLED_FAMILY)
        );
        assert_eq!(l.knows("hack nerd font mono"), Some(true));
    }

    #[test]
    fn families_of_faces() {
        assert_eq!(family_of_face("Consolas Bold Italic"), "Consolas");
        assert_eq!(family_of_face("Cascadia Mono Regular"), "Cascadia Mono");
        assert_eq!(family_of_face("Cascadia Mono Light"), "Cascadia Mono Light");
        assert_eq!(family_of_face("Bold"), "Bold");
        assert_eq!(family_of_face("Brougham BoldOblique"), "Brougham");
    }

    #[test]
    fn unloaded_list_knows_nothing() {
        let l = FontList::default();
        assert_eq!(l.knows("Consolas"), None);
        assert!(l.families().is_empty());
    }
}
