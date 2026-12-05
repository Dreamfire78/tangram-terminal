//! Writes the resources of the exe (VERSIONINFO for the file properties in Explorer, and the icon) as a compiled
//! `.res` file that the MSVC linker takes directly. No resource compiler and no dependency needed.

/// What the file properties show.
pub struct Info<'a> {
    /// Semver text, e.g. `0.1.0-dev.1` (ProductVersion).
    pub version: &'a str,
    pub product_name: &'a str,
    pub description: &'a str,
    pub copyright: &'a str,
    pub original_filename: &'a str,
}

/// `(major, minor, patch, build)` of a semver text: `0.1.0-dev.7` is `[0, 1, 0, 7]`, `1.2.3` is `[1, 2, 3, 0]`.
/// The build number is the last number of the pre-release part. Unparsable parts are 0.
pub fn numeric_version(semver: &str) -> [u16; 4] {
    let no_build = semver.split('+').next().unwrap_or("");
    let (core, pre) = match no_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (no_build, None),
    };
    let mut v = [0u16; 4];
    for (slot, part) in v.iter_mut().zip(core.split('.')).take(3) {
        *slot = part.parse().unwrap_or(0);
    }
    if let Some(pre) = pre {
        v[3] = pre
            .rsplit('.')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
    }
    v
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn pad4(b: &mut Vec<u8>) {
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
}

/// One node of the version tree (`wLength, wValueLength, wType, szKey, pad, value, pad, children`).
/// `value_len` is in words for text values and in bytes for binary values (as the format wants).
fn node(key: &str, text: bool, value: &[u8], value_len: usize, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    b.extend((value_len as u16).to_le_bytes());
    b.extend(u16::from(text).to_le_bytes());
    b.extend(utf16z(key));
    pad4(&mut b);
    b.extend(value);
    for c in children {
        pad4(&mut b);
        b.extend(c);
    }
    let len = (b.len() as u16).to_le_bytes();
    b[0] = len[0];
    b[1] = len[1];
    b
}

fn string(key: &str, value: &str) -> Vec<u8> {
    let v = utf16z(value);
    node(key, true, &v, v.len() / 2, &[])
}

/// The `VS_VERSIONINFO` structure.
fn version_info(info: &Info) -> Vec<u8> {
    let v = numeric_version(info.version);
    let ms = u32::from(v[0]) << 16 | u32::from(v[1]);
    let ls = u32::from(v[2]) << 16 | u32::from(v[3]);
    let prerelease = info.version.contains('-');
    let mut fixed = Vec::new();
    let flags = if prerelease { 2 } else { 0 }; // VS_FF_PRERELEASE
    for w in [
        0xFEEF_04BD,
        0x0001_0000,
        ms,
        ls,
        ms,
        ls,
        0x3F, // flags mask
        flags,
        0x0004_0004, // VOS_NT_WINDOWS32
        1,           // VFT_APP
        0,
        0,
        0,
    ] {
        fixed.extend(w.to_le_bytes());
    }
    let numeric = format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]);
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", info.product_name),
        ("FileDescription", info.description),
        ("FileVersion", numeric.as_str()),
        ("InternalName", info.original_filename),
        ("LegalCopyright", info.copyright),
        ("OriginalFilename", info.original_filename),
        ("ProductName", info.product_name),
        ("ProductVersion", info.version),
    ]
    .iter()
    .map(|(k, val)| string(k, val))
    .collect();
    // 0409 = English (US), 04B0 = Unicode.
    let table = node("040904B0", true, &[], 0, &strings);
    let string_info = node("StringFileInfo", true, &[], 0, &[table]);
    let translation = node("Translation", false, &[9, 4, 0xB0, 4], 4, &[]);
    let var_info = node("VarFileInfo", true, &[], 0, &[translation]);
    node(
        "VS_VERSION_INFO",
        false,
        &fixed,
        fixed.len(),
        &[string_info, var_info],
    )
}

/// Appends one resource (language English) to a `.res` file under construction.
fn push_resource(out: &mut Vec<u8>, kind: u16, id: u16, memory_flags: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    out.extend([0xFF, 0xFF]);
    out.extend(kind.to_le_bytes());
    out.extend([0xFF, 0xFF]);
    out.extend(id.to_le_bytes());
    out.extend(0u32.to_le_bytes()); // data version
    out.extend(memory_flags.to_le_bytes());
    out.extend(0x0409u16.to_le_bytes());
    out.extend(0u32.to_le_bytes()); // version
    out.extend(0u32.to_le_bytes()); // characteristics
    out.extend(data);
    pad4(out);
}

/// The icon resources of an `.ico` file: one `RT_ICON` per image (ids from 1) and the `RT_GROUP_ICON` (id 1) that
/// lists them. `None` if the file is not a well-formed icon file.
fn icon_resources(out: &mut Vec<u8>, ico: &[u8]) -> Option<()> {
    let u16_at =
        |at: usize| -> Option<u16> { Some(u16::from_le_bytes([*ico.get(at)?, *ico.get(at + 1)?])) };
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes([
            *ico.get(at)?,
            *ico.get(at + 1)?,
            *ico.get(at + 2)?,
            *ico.get(at + 3)?,
        ]))
    };
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    let count = u16_at(4)? as usize;
    let mut group = Vec::new();
    group.extend(0u16.to_le_bytes());
    group.extend(1u16.to_le_bytes());
    group.extend((count as u16).to_le_bytes());
    for i in 0..count {
        let entry = 6 + i * 16;
        let size = u32_at(entry + 8)? as usize;
        let offset = u32_at(entry + 12)? as usize;
        let image = ico.get(offset..offset.checked_add(size)?)?;
        let id = (i + 1) as u16;
        push_resource(out, 3, id, 0x1030, image); // RT_ICON, MOVEABLE | PURE | DISCARDABLE
        // GRPICONDIRENTRY: the first 12 bytes are those of the file entry, the last 2 are the resource id.
        group.extend(ico.get(entry..entry + 12)?);
        group.extend(id.to_le_bytes());
    }
    push_resource(out, 14, 1, 0x1030, &group); // RT_GROUP_ICON
    Some(())
}

/// A complete `.res` file with the version resource (id 1, English) and, if given, the icon of the exe
/// (the contents of an `.ico` file). An unusable icon file is left out.
pub fn res_file(info: &Info, ico: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    // The empty resource every .res file starts with.
    out.extend(0u32.to_le_bytes());
    out.extend(32u32.to_le_bytes());
    out.extend([0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0]);
    out.extend([0u8; 16]);
    push_resource(&mut out, 16, 1, 0x0030, &version_info(info)); // RT_VERSION, MOVEABLE | PURE
    if let Some(ico) = ico {
        let mark = out.len();
        if icon_resources(&mut out, ico).is_none() {
            out.truncate(mark);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_versions() {
        assert_eq!(numeric_version("0.1.0-dev.1"), [0, 1, 0, 1]);
        assert_eq!(numeric_version("0.1.0-dev.12+abc"), [0, 1, 0, 12]);
        assert_eq!(numeric_version("1.2.3"), [1, 2, 3, 0]);
        assert_eq!(numeric_version("1.2.3-rc.1"), [1, 2, 3, 1]);
        assert_eq!(numeric_version("x"), [0, 0, 0, 0]);
    }

    #[test]
    fn res_file_is_well_formed() {
        let info = Info {
            version: "0.1.0-dev.1",
            product_name: "Tangram Terminal",
            description: "Terminal",
            copyright: "(C) test",
            original_filename: "x.exe",
        };
        let r = res_file(&info, None);
        assert_eq!(r.len() % 4, 0);
        // Empty header (32 bytes), then the resource header (32 bytes) with the data size, then VS_VERSIONINFO.
        let size = u32::from_le_bytes([r[32], r[33], r[34], r[35]]) as usize;
        assert_eq!(r.len(), 64 + size + (4 - size % 4) % 4);
        let w = u16::from_le_bytes([r[64], r[65]]) as usize;
        assert_eq!(w, size, "wLength of the root covers the whole structure");
        let text = utf16z("Tangram Terminal");
        assert!(r.windows(text.len()).any(|x| x == text.as_slice()));
    }

    #[test]
    fn icon_resources_follow_the_ico_file() {
        // An icon file with two images (3 and 5 bytes).
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        for (size, offset) in [(3u32, 38u32), (5, 41)] {
            ico.extend([16, 16, 0, 0, 1, 0, 32, 0]);
            ico.extend(size.to_le_bytes());
            ico.extend(offset.to_le_bytes());
        }
        ico.extend([1, 2, 3, 4, 5, 6, 7, 8]);
        let info = Info {
            version: "1.0.0",
            product_name: "P",
            description: "D",
            copyright: "C",
            original_filename: "x.exe",
        };
        let plain = res_file(&info, None);
        let with = res_file(&info, Some(&ico));
        assert_eq!(with.len() % 4, 0);
        assert!(with.len() > plain.len() + 3 * 32 + 3 + 5 + 6 + 28);
        assert!(with.windows(3).any(|x| x == [1, 2, 3]));
        // A broken file adds nothing.
        assert_eq!(res_file(&info, Some(&[1, 2, 3])), plain);
        assert_eq!(res_file(&info, Some(&ico[..30])), plain);
    }
}
