//! Path rules of a target system (`PathStyle`), independent of the host the code runs on.
//!
//! The free functions `join`, `parent` and `normalize` follow the rules of the host. A remote file system (helper) can use other rules: a Linux target seen from Windows has `/` as the only separator, and a backslash is
//! an ordinary character of a file name. `PathStyle` carries these rules explicitly; `FileSystem::path_style` says
//! which one a file system uses.
//!
//! POSIX rules are implemented lexically here (identical on every host). Windows rules use the host's
//! `std::path` on a Windows host; on other hosts there is only a simple fallback (`normalize` answers `Unsupported`),
//! because a Windows target from a Unix host is not planned.

use crate::error::{ErrorKind, FsError, Result};

/// Path rules of a system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathStyle {
    /// `/` separates, paths start at `/`, everything else (including `\`) belongs to a name.
    Posix,
    /// Drive letters / UNC, `\` and `/` separate.
    Windows,
}

/// One part of a path for a breadcrumb bar: the label to show and the path up to and including it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCrumb {
    pub label: String,
    pub path: String,
}

impl PathStyle {
    /// Style of the system this code runs on.
    pub fn host() -> Self {
        if cfg!(windows) {
            PathStyle::Windows
        } else {
            PathStyle::Posix
        }
    }

    /// The separator this style writes.
    pub fn separator(self) -> char {
        match self {
            PathStyle::Posix => '/',
            PathStyle::Windows => '\\',
        }
    }

    /// Whether `c` separates path components in this style.
    pub fn is_separator(self, c: char) -> bool {
        match self {
            PathStyle::Posix => c == '/',
            PathStyle::Windows => c == '/' || c == '\\',
        }
    }

    /// Absolute, normalized path for user input (see `crate::normalize`), with the rules of this style.
    pub fn normalize(self, input: &str, base: Option<&str>, home: Option<&str>) -> Result<String> {
        match self {
            PathStyle::Posix => posix::normalize(input, base, home),
            PathStyle::Windows => windows::normalize(input, base, home),
        }
    }

    /// Join a directory and a child name. An absolute `name` replaces `dir` (like `Path::join`).
    pub fn join(self, dir: &str, name: &str) -> String {
        match self {
            PathStyle::Posix => posix::join(dir, name),
            PathStyle::Windows => windows::join(dir, name),
        }
    }

    /// Parent directory (`None` at the root and for a single relative component).
    pub fn parent(self, path: &str) -> Option<String> {
        match self {
            PathStyle::Posix => posix::parent(path),
            PathStyle::Windows => windows::parent(path),
        }
    }

    /// Last component (`None` for the root, `..` or an empty path).
    pub fn file_name(self, path: &str) -> Option<String> {
        match self {
            PathStyle::Posix => posix::file_name(path),
            PathStyle::Windows => windows::file_name(path),
        }
    }

    /// Whether `path` is absolute in this style.
    pub fn is_absolute(self, path: &str) -> bool {
        match self {
            PathStyle::Posix => path.starts_with('/'),
            PathStyle::Windows => windows::is_absolute(path),
        }
    }

    /// The name of the child of `dir` that `path` lies in (`/a`, `/a/b/c` → `b`); `None` if `path` is not below
    /// `dir`. Compares whole components (`/ab` is not below `/a`).
    pub fn child_of(self, dir: &str, path: &str) -> Option<String> {
        match self {
            PathStyle::Posix => posix::child_of(dir, path),
            PathStyle::Windows => windows::child_of(dir, path),
        }
    }

    /// The parts of an absolute path for a breadcrumb bar: POSIX `/home/u` → `/`, `home`, `u`;
    /// Windows `C:\Users\u` → `C:`, `Users`, `u` (UNC paths start with `\\server\share`).
    pub fn crumbs(self, path: &str) -> Vec<PathCrumb> {
        match self {
            PathStyle::Posix => posix::crumbs(path),
            PathStyle::Windows => windows::crumbs(path),
        }
    }
}

/// POSIX rules, lexical, the same on every host.
mod posix {
    use super::*;

    /// Components of a path: empty and `.` parts dropped, `..` kept (lexical only).
    fn parts(path: &str) -> impl Iterator<Item = &str> {
        path.split('/').filter(|s| !s.is_empty() && *s != ".")
    }

    pub(super) fn normalize(input: &str, base: Option<&str>, home: Option<&str>) -> Result<String> {
        let input = input.trim();
        if input.is_empty() || input.contains('\0') {
            return Err(FsError::new(
                ErrorKind::InvalidPath,
                input,
                "empty or invalid",
            ));
        }
        let full = if input == "~" || input.starts_with("~/") {
            let home =
                home.ok_or_else(|| FsError::new(ErrorKind::InvalidPath, input, "no home"))?;
            format!("{home}/{}", &input[1..])
        } else if input.starts_with('/') {
            input.to_owned()
        } else {
            let base = base.ok_or_else(|| {
                FsError::new(
                    ErrorKind::InvalidPath,
                    input,
                    "relative path without base directory",
                )
            })?;
            format!("{base}/{input}")
        };
        if !full.starts_with('/') {
            return Err(FsError::new(ErrorKind::InvalidPath, input, "not absolute"));
        }
        let mut out: Vec<&str> = Vec::new();
        for seg in parts(&full) {
            if seg == ".." {
                out.pop();
            } else {
                out.push(seg);
            }
        }
        Ok(format!("/{}", out.join("/")))
    }

    pub(super) fn join(dir: &str, name: &str) -> String {
        if name.starts_with('/') || dir.is_empty() {
            name.to_owned()
        } else if name.is_empty() || dir.ends_with('/') {
            format!("{dir}{name}")
        } else {
            format!("{dir}/{name}")
        }
    }

    pub(super) fn parent(path: &str) -> Option<String> {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            // "/" (or "///"): the root has no parent; "" neither.
            return None;
        }
        let idx = trimmed.rfind('/')?;
        let head = trimmed[..idx].trim_end_matches('/');
        if head.is_empty() {
            Some("/".to_owned())
        } else {
            Some(head.to_owned())
        }
    }

    pub(super) fn file_name(path: &str) -> Option<String> {
        let last = path.trim_end_matches('/').rsplit('/').next()?;
        match last {
            "" | "." | ".." => None,
            s => Some(s.to_owned()),
        }
    }

    pub(super) fn child_of(dir: &str, path: &str) -> Option<String> {
        if dir.starts_with('/') != path.starts_with('/') {
            return None;
        }
        let mut p = parts(path);
        for d in parts(dir) {
            if p.next()? != d {
                return None;
            }
        }
        p.next().map(str::to_owned)
    }

    pub(super) fn crumbs(path: &str) -> Vec<PathCrumb> {
        let mut out = Vec::new();
        let mut acc = String::new();
        if path.starts_with('/') {
            acc.push('/');
            out.push(PathCrumb {
                label: "/".to_owned(),
                path: "/".to_owned(),
            });
        }
        for seg in parts(path) {
            if !acc.is_empty() && !acc.ends_with('/') {
                acc.push('/');
            }
            acc.push_str(seg);
            out.push(PathCrumb {
                label: seg.to_owned(),
                path: acc.clone(),
            });
        }
        out
    }
}

/// Windows rules: the host's `std::path` on a Windows host.
#[cfg(windows)]
mod windows {
    use super::*;
    use std::path::{Component, Path, PathBuf};

    pub(super) fn normalize(input: &str, base: Option<&str>, home: Option<&str>) -> Result<String> {
        crate::path::normalize(input, base, home)
    }

    pub(super) fn join(dir: &str, name: &str) -> String {
        crate::path::join(dir, name)
    }

    pub(super) fn parent(path: &str) -> Option<String> {
        crate::path::parent(path)
    }

    pub(super) fn file_name(path: &str) -> Option<String> {
        Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }

    pub(super) fn is_absolute(path: &str) -> bool {
        Path::new(path).is_absolute()
    }

    pub(super) fn child_of(dir: &str, path: &str) -> Option<String> {
        let rest = Path::new(path).strip_prefix(Path::new(dir)).ok()?;
        rest.components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
    }

    pub(super) fn crumbs(path: &str) -> Vec<PathCrumb> {
        let mut out = Vec::new();
        let mut acc = PathBuf::new();
        let mut prefix: Option<String> = None;
        let text = |p: &PathBuf| p.to_string_lossy().into_owned();
        for c in Path::new(path).components() {
            match c {
                Component::Prefix(p) => {
                    let s = p.as_os_str().to_string_lossy().into_owned();
                    acc.push(&s);
                    prefix = Some(s);
                }
                Component::RootDir => {
                    acc.push("\\");
                    let label = prefix.take().unwrap_or_else(|| "\\".to_owned());
                    out.push(PathCrumb {
                        label,
                        path: text(&acc),
                    });
                }
                Component::Normal(n) => {
                    if let Some(p) = prefix.take() {
                        // A prefix without root (`C:x`): show it on its own.
                        out.push(PathCrumb {
                            label: p,
                            path: text(&acc),
                        });
                    }
                    acc.push(n);
                    out.push(PathCrumb {
                        label: n.to_string_lossy().into_owned(),
                        path: text(&acc),
                    });
                }
                Component::CurDir | Component::ParentDir => {}
            }
        }
        if let Some(p) = prefix {
            out.push(PathCrumb {
                label: p,
                path: text(&acc),
            });
        }
        out
    }
}

/// Windows rules on a non-Windows host: a simple lexical fallback (a Windows target from a Unix host is not
/// planned). `\` and `/` separate; drive and UNC prefixes are not interpreted.
#[cfg(not(windows))]
mod windows {
    use super::*;

    fn is_sep(c: char) -> bool {
        c == '\\' || c == '/'
    }

    pub(super) fn normalize(
        input: &str,
        _base: Option<&str>,
        _home: Option<&str>,
    ) -> Result<String> {
        Err(FsError::new(
            ErrorKind::Unsupported,
            input,
            "Windows paths can only be normalized on a Windows host",
        ))
    }

    pub(super) fn join(dir: &str, name: &str) -> String {
        if is_absolute(name) || dir.is_empty() {
            name.to_owned()
        } else if name.is_empty() || dir.ends_with(is_sep) {
            format!("{dir}{name}")
        } else {
            format!("{dir}\\{name}")
        }
    }

    pub(super) fn parent(path: &str) -> Option<String> {
        let trimmed = path.trim_end_matches(is_sep);
        let idx = trimmed.rfind(is_sep)?;
        let head = &trimmed[..=idx];
        let stripped = head.trim_end_matches(is_sep);
        if stripped.is_empty() || stripped.ends_with(':') {
            Some(head.to_owned())
        } else {
            Some(stripped.to_owned())
        }
    }

    pub(super) fn file_name(path: &str) -> Option<String> {
        let last = path.trim_end_matches(is_sep).rsplit(is_sep).next()?;
        match last {
            "" | "." | ".." => None,
            s if s.ends_with(':') => None,
            s => Some(s.to_owned()),
        }
    }

    pub(super) fn is_absolute(path: &str) -> bool {
        let b = path.as_bytes();
        path.starts_with("\\\\")
            || (b.len() >= 3 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
    }

    fn parts(path: &str) -> impl Iterator<Item = &str> {
        path.split(is_sep).filter(|s| !s.is_empty() && *s != ".")
    }

    pub(super) fn child_of(dir: &str, path: &str) -> Option<String> {
        let mut p = parts(path);
        for d in parts(dir) {
            if !p.next()?.eq_ignore_ascii_case(d) {
                return None;
            }
        }
        p.next().map(str::to_owned)
    }

    pub(super) fn crumbs(path: &str) -> Vec<PathCrumb> {
        let mut out = Vec::new();
        let mut acc = String::new();
        for seg in parts(path) {
            if !acc.is_empty() {
                acc.push('\\');
            }
            acc.push_str(seg);
            let shown = if seg.ends_with(':') {
                format!("{acc}\\")
            } else {
                acc.clone()
            };
            out.push(PathCrumb {
                label: seg.to_owned(),
                path: shown,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: PathStyle = PathStyle::Posix;

    fn crumb_paths(v: &[PathCrumb]) -> Vec<(&str, &str)> {
        v.iter()
            .map(|c| (c.label.as_str(), c.path.as_str()))
            .collect()
    }

    #[test]
    fn posix_normalize() {
        let h = Some("/home/u");
        assert_eq!(P.normalize("/", None, h).unwrap(), "/");
        assert_eq!(P.normalize("~", None, h).unwrap(), "/home/u");
        assert_eq!(P.normalize("~/a//b/", None, h).unwrap(), "/home/u/a/b");
        assert_eq!(P.normalize("/home/x/..", None, h).unwrap(), "/home");
        assert_eq!(P.normalize("x/../y", Some("/srv"), h).unwrap(), "/srv/y");
        assert_eq!(P.normalize("/../..", None, h).unwrap(), "/");
        assert_eq!(P.normalize("./a\\b", Some("/"), h).unwrap(), "/a\\b");
        assert_eq!(P.normalize("  /t  ", None, h).unwrap(), "/t");
        // `~x` is a name, not a home directory.
        assert_eq!(P.normalize("~x", Some("/b"), h).unwrap(), "/b/~x");
        // A Windows-looking input is relative on POSIX.
        assert_eq!(
            P.normalize("C:\\Users", Some("/srv"), h).unwrap(),
            "/srv/C:\\Users"
        );
        assert_eq!(
            P.normalize("/ä ö/ü €/  x ", None, h).unwrap(),
            "/ä ö/ü €/  x"
        );
        assert_eq!(P.normalize("/a/./b/.", None, h).unwrap(), "/a/b");
    }

    #[test]
    fn posix_normalize_errors() {
        for (input, base, home) in [
            ("", None, None),
            ("a\0b", None, None),
            ("rel", None, None),
            ("~", None, None),
            ("~/x", None, None),
            ("rel", Some("not-abs"), None),
        ] {
            assert_eq!(
                P.normalize(input, base, home).unwrap_err().kind(),
                ErrorKind::InvalidPath,
                "{input:?}"
            );
        }
    }

    #[test]
    fn posix_join() {
        assert_eq!(P.join("/", "etc"), "/etc");
        assert_eq!(P.join("/home/u", "a b"), "/home/u/a b");
        assert_eq!(P.join("/home/u/", "x"), "/home/u/x");
        assert_eq!(P.join("/a", "b\\c"), "/a/b\\c");
        // A drive-looking name is an ordinary name (Path::join on Windows would replace the base).
        assert_eq!(P.join("/a", "C:x"), "/a/C:x");
        assert_eq!(P.join("/a", "C:\\x"), "/a/C:\\x");
        assert_eq!(P.join("/a", "/abs"), "/abs");
        assert_eq!(P.join("", "x"), "x");
        assert_eq!(P.join("/a", ""), "/a");
    }

    #[test]
    fn posix_parent() {
        assert_eq!(P.parent("/"), None);
        assert_eq!(P.parent("//"), None);
        assert_eq!(P.parent(""), None);
        assert_eq!(P.parent("/home").as_deref(), Some("/"));
        assert_eq!(P.parent("/home/u").as_deref(), Some("/home"));
        assert_eq!(P.parent("/home/u/").as_deref(), Some("/home"));
        assert_eq!(P.parent("/a//b").as_deref(), Some("/a"));
        assert_eq!(P.parent("/a\\b").as_deref(), Some("/"));
        assert_eq!(P.parent("/a/b\\c").as_deref(), Some("/a"));
        assert_eq!(P.parent("rel"), None);
        assert_eq!(P.parent("a/b").as_deref(), Some("a"));
        // join and parent are inverse.
        assert_eq!(P.parent(&P.join("/x/y", "z\\w")).as_deref(), Some("/x/y"));
    }

    #[test]
    fn posix_file_name_and_absolute() {
        assert_eq!(P.file_name("/"), None);
        assert_eq!(P.file_name(""), None);
        assert_eq!(P.file_name("/a/.."), None);
        assert_eq!(P.file_name("/a/b").as_deref(), Some("b"));
        assert_eq!(P.file_name("/a/b/").as_deref(), Some("b"));
        assert_eq!(P.file_name("/a/b\\c").as_deref(), Some("b\\c"));
        assert_eq!(P.file_name("/x/C:").as_deref(), Some("C:"));
        assert!(P.is_absolute("/"));
        assert!(!P.is_absolute("C:\\x"));
        assert!(!P.is_absolute("\\\\srv\\share"));
        assert!(!P.is_absolute("~"));
    }

    #[test]
    fn posix_child_of() {
        assert_eq!(P.child_of("/a", "/a/b/c").as_deref(), Some("b"));
        assert_eq!(P.child_of("/", "/a/b").as_deref(), Some("a"));
        assert_eq!(P.child_of("/a/", "/a//b").as_deref(), Some("b"));
        assert_eq!(P.child_of("/a", "/ab/c"), None);
        assert_eq!(P.child_of("/a", "/a"), None);
        assert_eq!(P.child_of("/a", "/b/c"), None);
        assert_eq!(P.child_of("/a", "/a/b\\c/d").as_deref(), Some("b\\c"));
        // Case matters on POSIX.
        assert_eq!(P.child_of("/A", "/a/b"), None);
    }

    #[test]
    fn posix_crumbs() {
        assert_eq!(crumb_paths(&P.crumbs("/")), vec![("/", "/")]);
        assert_eq!(
            crumb_paths(&P.crumbs("/home/u\\v")),
            vec![("/", "/"), ("home", "/home"), ("u\\v", "/home/u\\v")]
        );
        assert_eq!(
            crumb_paths(&P.crumbs("//a//b/")),
            vec![("/", "/"), ("a", "/a"), ("b", "/a/b")]
        );
    }

    #[test]
    fn host_style_matches_free_functions() {
        let h = PathStyle::host();
        let base = if cfg!(windows) { r"C:\x" } else { "/x" };
        assert_eq!(h.join(base, "y"), crate::join(base, "y"));
        assert_eq!(
            h.parent(&h.join(base, "y")),
            crate::parent(&crate::join(base, "y"))
        );
        assert_eq!(
            h.normalize("y/../z", Some(base), None).unwrap(),
            crate::normalize("y/../z", Some(base), None).unwrap()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_style_on_windows_host() {
        let w = PathStyle::Windows;
        assert_eq!(w.join(r"C:\a", "b"), r"C:\a\b");
        assert_eq!(w.parent(r"C:\a\b").as_deref(), Some(r"C:\a"));
        assert_eq!(w.file_name(r"C:\a\b.txt").as_deref(), Some("b.txt"));
        assert_eq!(w.child_of(r"C:\a", r"C:\a\b\c").as_deref(), Some("b"));
        assert!(w.is_absolute(r"C:\a"));
        assert!(!w.is_absolute("/a"));
        assert_eq!(
            crumb_paths(&w.crumbs(r"C:\Users\u")),
            vec![("C:", r"C:\"), ("Users", r"C:\Users"), ("u", r"C:\Users\u")]
        );
        assert_eq!(
            crumb_paths(&w.crumbs(r"\\srv\share\d")),
            vec![(r"\\srv\share", r"\\srv\share\"), ("d", r"\\srv\share\d")]
        );
        assert_eq!(w.normalize("C:/a/../b", None, None).unwrap(), r"C:\b");
    }
}
