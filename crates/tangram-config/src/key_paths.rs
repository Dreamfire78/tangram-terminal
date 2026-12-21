//! `key_paths.toml`: what the program remembers about key files the user did not enter himself (configuration
//! folder, so it moves with a portable installation):
//!
//! * `imported`: the `identity_file` values of connections taken over by an import (MobaXterm, PuTTY,
//!   SuperPuTTY). As long as an entry of `connections.toml` still has exactly that value, its key file counts as
//!   imported, not as entered by the user ([`crate::ResolvedHost::foreign_identity_files`]).
//! * `approved`: key files on other computers the user agreed to open (in the spelling of
//!   `tangram_base::netpath::compare_key`, which the caller applies). A team file or an import never writes here.
//!
//! Never in a team file: a changed team file must not be able to approve its own paths.

use std::path::Path;

use crate::edit::{save_error, write_atomic};
use crate::error::{ConfigIssue, read_file};
use crate::paths::Paths;
use tangram_i18n::t;

/// The content of `key_paths.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyPaths {
    /// `identity_file` values written by an import, as written.
    pub imported: Vec<String>,
    /// Approved key files on other computers (compare keys).
    pub approved: Vec<String>,
}

impl KeyPaths {
    /// Parses the text of the file. Values that are not strings are left out; a syntax error gives an empty list
    /// (nothing approved: the program asks again, which is the safe side).
    pub fn parse(src: &str) -> Self {
        let Ok(table) = src.parse::<toml::Table>() else {
            return Self::default();
        };
        let list = |key: &str| -> Vec<String> {
            table
                .get(key)
                .and_then(toml::Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(toml::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            imported: list("imported"),
            approved: list("approved"),
        }
    }

    /// Loads the file of `paths`; missing or unreadable: empty.
    pub fn load(paths: &Paths) -> Self {
        read_file(&paths.key_paths_file())
            .map(|s| Self::parse(&s))
            .unwrap_or_default()
    }

    /// The text of the file.
    pub fn to_toml(&self) -> String {
        let mut doc = toml_edit::DocumentMut::new();
        for (key, list) in [("imported", &self.imported), ("approved", &self.approved)] {
            if list.is_empty() {
                continue;
            }
            let mut arr: toml_edit::Array = list.iter().map(String::as_str).collect();
            for v in arr.iter_mut() {
                v.decor_mut().set_prefix("\n    ");
            }
            arr.set_trailing_comma(true);
            arr.set_trailing("\n");
            doc[key] = toml_edit::value(arr);
        }
        doc.to_string()
    }

    /// Whether `identity_file` (as written in `connections.toml`) was written by an import.
    pub fn is_imported(&self, identity_file: &str) -> bool {
        self.imported.iter().any(|i| i == identity_file)
    }

    /// Whether the key file with compare key `key` was approved.
    pub fn is_approved(&self, key: &str) -> bool {
        self.approved.iter().any(|a| a == key)
    }
}

/// Reads the file again, lets `change` change it and writes it back if something changed (atomically).
fn update(
    paths: &Paths,
    change: impl FnOnce(&mut KeyPaths) -> bool,
) -> Result<KeyPaths, ConfigIssue> {
    let file = paths.key_paths_file();
    let mut k = if file.is_file() {
        KeyPaths::parse(&read_file(&file)?)
    } else {
        KeyPaths::default()
    };
    if change(&mut k) {
        write(&file, &k)?;
    }
    Ok(k)
}

fn write(file: &Path, k: &KeyPaths) -> Result<(), ConfigIssue> {
    write_atomic(file, &k.to_toml())
        .map_err(|e| save_error(file, t::config_issue::what_key_paths(), &e))
}

/// Remembers that the user agreed to open the key file with compare key `key`. Returns the new content.
pub fn approve_key_path(paths: &Paths, key: &str) -> Result<KeyPaths, ConfigIssue> {
    update(paths, |k| {
        if k.is_approved(key) {
            return false;
        }
        k.approved.push(key.to_owned());
        true
    })
}

/// Remembers the `identity_file` values of imported connections (as written to `connections.toml`).
pub fn record_imported_key_paths(paths: &Paths, values: &[String]) -> Result<(), ConfigIssue> {
    update(paths, |k| {
        let mut changed = false;
        for v in values {
            if !v.trim().is_empty() && !k.is_imported(v) {
                k.imported.push(v.clone());
                changed = true;
            }
        }
        changed
    })
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_round_trips_and_bad_files_are_empty() {
        let k = KeyPaths {
            imported: vec![r"\\srv\share\k".into(), r"C:\Keys\a b.ppk".into()],
            approved: vec![r"\\srv\share\k".into()],
        };
        assert_eq!(KeyPaths::parse(&k.to_toml()), k);
        assert_eq!(KeyPaths::parse("approved = ["), KeyPaths::default());
        assert_eq!(
            KeyPaths::parse("approved = 3\nimported = [1, 'x']").imported,
            ["x"]
        );
        assert!(k.is_imported(r"\\srv\share\k"));
        assert!(!k.is_imported(r"\\srv\share\k2"));
        assert!(k.is_approved(r"\\srv\share\k"));
    }

    #[test]
    fn approvals_and_imports_are_added_once() {
        let dir = crate::paths::testutil::TempDir::new("key-paths");
        let paths = Paths::in_home(dir.0.clone());
        assert_eq!(KeyPaths::load(&paths), KeyPaths::default());
        approve_key_path(&paths, r"\\srv\share\k").unwrap();
        let k = approve_key_path(&paths, r"\\srv\share\k").unwrap();
        assert_eq!(k.approved, [r"\\srv\share\k"]);
        record_imported_key_paths(
            &paths,
            &[r"\\a\b\c".into(), String::new(), r"\\a\b\c".into()],
        )
        .unwrap();
        let k = KeyPaths::load(&paths);
        assert_eq!(k.imported, [r"\\a\b\c"]);
        assert_eq!(k.approved, [r"\\srv\share\k"]);
    }
}
