//! Test-only helpers. Used as a dev-dependency by the other crates; never part of the product.
//!
//! [`TestDir`] is the one way tests create temporary folders: unique name below the system temp folder,
//! deleted again on drop (also while unwinding after a failed assertion). [`entries`] lists what is in a folder
//! (left-over temporary files); `acl` (Windows) gives a file its own access rights and reads them back.

#![warn(missing_docs)]

#[cfg(windows)]
pub mod acl;

use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A temporary folder that is deleted (recursively) when dropped.
///
/// Derefs to [`Path`], so `dir.join("x")`, `&dir` (as `&Path`) and `AsRef<Path>` work like with a `PathBuf`.
/// Needs an owned `PathBuf`? Use `dir.to_path_buf()`, but keep the `TestDir` alive as long as it is used.
#[derive(Debug)]
pub struct TestDir(tempfile::TempDir);

impl TestDir {
    /// Creates a new empty folder named `tangram-test-<tag>-<random>`.
    ///
    /// # Panics
    /// If the folder cannot be created (tests only).
    #[must_use]
    pub fn new(tag: &str) -> Self {
        match tempfile::Builder::new()
            .prefix(&format!("tangram-test-{tag}-"))
            .tempdir()
        {
            Ok(d) => Self(d),
            Err(e) => panic!("cannot create temporary test folder: {e}"),
        }
    }

    /// The folder path.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Same as [`TestDir::path`] (name known from `PathBuf`).
    #[must_use]
    pub fn as_path(&self) -> &Path {
        self.0.path()
    }

    /// Keeps the folder (no deletion on drop) and returns its path. For debugging a failing test only.
    #[must_use]
    pub fn keep(self) -> PathBuf {
        self.0.keep()
    }
}

impl Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.0.path()
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        self.0.path()
    }
}

impl AsRef<std::ffi::OsStr> for TestDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.0.path().as_os_str()
    }
}

/// The names in `dir`, sorted (e.g. to check that no temporary file is left next to a written file).
///
/// # Panics
/// If the folder cannot be read (tests only).
#[must_use]
pub fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) => panic!("cannot read {}: {e}", dir.display()),
    };
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_on_drop() {
        let d = TestDir::new("self");
        let p = d.to_path_buf();
        std::fs::write(d.join("f"), b"x").unwrap();
        assert!(p.join("f").exists());
        drop(d);
        assert!(!p.exists());
    }

    #[test]
    fn deleted_on_panic() {
        let p = std::sync::Mutex::new(PathBuf::new());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let d = TestDir::new("panic");
            *p.lock().unwrap() = d.to_path_buf();
            panic!("test failure");
        }));
        assert!(r.is_err());
        assert!(!p.lock().unwrap().exists());
    }

    #[test]
    fn unique() {
        let a = TestDir::new("u");
        let b = TestDir::new("u");
        assert_ne!(a.path(), b.path());
    }
}
