//! Lexical path handling: `~` expansion, relative paths, `.`/`..`, UNC. Does not touch the disk.

use crate::error::{ErrorKind, FsError, Result};
use std::path::{Component, Path, PathBuf};

/// Normalize `input` into an absolute path string.
///
/// * `~` / `~/x` is expanded with `home`.
/// * Relative paths are resolved against `base` (error if `base` is `None`).
/// * `.` and `..` are resolved lexically (symlinks are not followed); `..` never goes above the root.
/// * Windows: `/` becomes `\`, a bare drive (`C:`) becomes `C:\`, UNC paths stay UNC.
pub fn normalize(input: &str, base: Option<&str>, home: Option<&str>) -> Result<String> {
    let input = input.trim();
    if input.is_empty() || input.contains('\0') {
        return Err(FsError::new(
            ErrorKind::InvalidPath,
            input,
            "empty or invalid",
        ));
    }
    let expanded: PathBuf = if input == "~" || input.starts_with("~/") || input.starts_with("~\\") {
        let home = home.ok_or_else(|| FsError::new(ErrorKind::InvalidPath, input, "no home"))?;
        let mut p = PathBuf::from(home);
        let rest = input[1..].trim_start_matches(['/', '\\']);
        if !rest.is_empty() {
            p.push(rest);
        }
        p
    } else {
        PathBuf::from(input)
    };

    let full = if expanded.has_root() && !is_rootless_drive(&expanded) {
        if expanded.is_absolute() {
            expanded
        } else {
            // Windows `\foo`: keep the drive of `base` if there is one.
            match base {
                Some(b) => Path::new(b).join(&expanded),
                None => expanded,
            }
        }
    } else {
        match base {
            Some(b) if !is_bare_drive(&expanded) => Path::new(b).join(&expanded),
            _ if is_bare_drive(&expanded) => expanded,
            _ => {
                return Err(FsError::new(
                    ErrorKind::InvalidPath,
                    input,
                    "relative path without base directory",
                ));
            }
        }
    };

    let mut prefix: Option<std::ffi::OsString> = None;
    let mut has_root = false;
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for c in full.components() {
        match c {
            Component::Prefix(p) => prefix = Some(p.as_os_str().to_owned()),
            Component::RootDir => has_root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(n) => parts.push(n.to_owned()),
        }
    }
    if prefix.is_none() && !has_root {
        return Err(FsError::new(ErrorKind::InvalidPath, input, "not absolute"));
    }
    let mut out = PathBuf::new();
    if let Some(p) = prefix {
        out.push(p);
    }
    // A prefix alone ("C:") is drive-relative; always add the root.
    out.push(std::path::MAIN_SEPARATOR_STR);
    for p in parts {
        out.push(p);
    }
    Ok(out.to_string_lossy().into_owned())
}

fn is_bare_drive(p: &Path) -> bool {
    let mut c = p.components();
    matches!(c.next(), Some(Component::Prefix(_))) && c.next().is_none()
}

/// `C:foo` style: has a prefix but no root (only meaningful on Windows).
fn is_rootless_drive(p: &Path) -> bool {
    let mut c = p.components();
    matches!(c.next(), Some(Component::Prefix(_))) && !p.has_root()
}

/// Parent directory of `path` (`None` at the root).
pub fn parent(path: &str) -> Option<String> {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

/// Join a directory and a child name.
pub fn join(dir: &str, name: &str) -> String {
    Path::new(dir).join(name).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    mod win {
        use super::*;

        #[test]
        fn basics() {
            assert_eq!(normalize("C:/a/./b/../c", None, None).unwrap(), r"C:\a\c");
            assert_eq!(normalize("C:", None, None).unwrap(), r"C:\");
            assert_eq!(normalize("sub", Some(r"C:\x"), None).unwrap(), r"C:\x\sub");
            assert_eq!(normalize("..", Some(r"C:\x"), None).unwrap(), r"C:\");
            assert_eq!(normalize(r"C:\..\..", None, None).unwrap(), r"C:\");
            assert_eq!(
                normalize("~/docs", None, Some(r"C:\Users\u")).unwrap(),
                r"C:\Users\u\docs"
            );
            assert_eq!(
                normalize("~", None, Some(r"C:\Users\u")).unwrap(),
                r"C:\Users\u"
            );
        }

        #[test]
        fn unc_and_root_relative() {
            assert_eq!(
                normalize(r"\\srv\share\a\..\b", None, None).unwrap(),
                r"\\srv\share\b"
            );
            assert_eq!(
                normalize(r"\top", Some(r"D:\x\y"), None).unwrap(),
                r"D:\top"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_basics() {
        assert_eq!(normalize("/a/./b/../c", None, None).unwrap(), "/a/c");
        assert_eq!(normalize("x", Some("/tmp"), None).unwrap(), "/tmp/x");
        assert_eq!(normalize("/../..", None, None).unwrap(), "/");
        assert_eq!(
            normalize("~/d", None, Some("/home/u")).unwrap(),
            "/home/u/d"
        );
    }

    #[test]
    fn errors() {
        assert!(normalize("", None, None).is_err());
        assert!(normalize("rel", None, None).is_err());
        assert!(normalize("~", None, None).is_err());
    }

    #[test]
    fn parent_and_join() {
        let j = join("base", "child");
        assert_eq!(parent(&j).as_deref(), Some("base"));
    }
}
