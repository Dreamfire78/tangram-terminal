//! Junctions and symbolic links that lead to a network location.
//!
//! A local folder that is a link to `\\server\share` must ask like the UNC path itself. Only
//! the link is read (`symlink_metadata`, `read_link`: the stored target text), never the
//! target, so a server that does not answer cannot block anything. Windows only.

/// How many links in a row are followed (a link whose target is a link ...).
#[cfg(windows)]
const MAX_HOPS: usize = 8;

/// Whether `path` or one of its parent folders is a link that leads to a network location
/// (a UNC path, or a drive for which `remote_drive` says "network").
#[cfg(windows)]
pub(super) fn reaches_network(path: &str, remote_drive: &dyn Fn(&str) -> bool) -> bool {
    reaches(std::path::Path::new(path), remote_drive, 0)
}

#[cfg(not(windows))]
pub(super) fn reaches_network(_path: &str, _remote_drive: &dyn Fn(&str) -> bool) -> bool {
    false
}

#[cfg(windows)]
fn reaches(path: &std::path::Path, remote_drive: &dyn Fn(&str) -> bool, hops: usize) -> bool {
    use std::os::windows::fs::MetadataExt;
    if hops > MAX_HOPS {
        // A chain this long (or a loop) is not trusted.
        return true;
    }
    for dir in path.ancestors() {
        // `symlink_metadata` does not follow the link, so it never reaches the target.
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            continue;
        };
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT == 0 {
            continue;
        }
        let Ok(target) = std::fs::read_link(dir) else {
            continue;
        };
        let target = normalize_target(&target.to_string_lossy());
        if target.starts_with(r"\\") || remote_drive(&target) {
            return true;
        }
        let t = std::path::Path::new(&target);
        if t.is_absolute() && reaches(t, remote_drive, hops + 1) {
            return true;
        }
    }
    false
}

/// The target text of a link in the usual form: NT prefixes of junction targets (`\??\C:\x`,
/// `\??\UNC\srv\share`, `\\?\UNC\srv\share`) removed, UNC targets as `\\srv\share`.
#[cfg(any(windows, test))]
pub(super) fn normalize_target(raw: &str) -> String {
    let s = raw.replace('/', "\\");
    let s = match s.strip_prefix(r"\??\").or_else(|| s.strip_prefix(r"\\?\")) {
        Some(rest) => rest.to_owned(),
        None => s,
    };
    match s.get(..4) {
        Some(p) if p.eq_ignore_ascii_case(r"UNC\") => format!(r"\\{}", &s[4..]),
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_target;

    #[test]
    fn nt_prefixes_are_removed() {
        assert_eq!(normalize_target(r"\??\UNC\srv\share"), r"\\srv\share");
        assert_eq!(normalize_target(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
        assert_eq!(normalize_target(r"\??\C:\data"), r"C:\data");
        assert_eq!(normalize_target(r"\\?\C:\data"), r"C:\data");
        assert_eq!(normalize_target(r"\\srv\share"), r"\\srv\share");
        assert_eq!(normalize_target(r"D:\x"), r"D:\x");
    }
}
