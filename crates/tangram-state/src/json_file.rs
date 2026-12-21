//! [`JsonFile`]: a small JSON state file of the program (a map or a list it remembers between runs).

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use tangram_base::ReplaceOptions;

/// A small state file holding one JSON value of type `T`, read and written whole.
///
/// - [`load`](Self::load) never fails: a missing, unreadable or broken file reads as `T::default()` (the program
///   then simply starts over with what it remembers).
/// - [`save`](Self::save) removes the file when the value is `T::default()` (nothing to remember) and otherwise
///   replaces it atomically through [`tangram_base::replace_file`] with [`ReplaceOptions::private`] (on Unix the
///   file is 0600; on Windows an existing file keeps its access rights). The folder is not created: it is the state
///   folder, which the program creates at start.
///
/// The file is not locked and not cached; callers that keep the value in memory load once and save after each change.
pub struct JsonFile<T> {
    path: PathBuf,
    // `fn() -> T`: the file neither owns a `T` nor limits `Send`/`Sync`.
    _value: PhantomData<fn() -> T>,
}

impl<T> JsonFile<T> {
    /// The file at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            _value: PhantomData,
        }
    }

    /// The file `name` in the folder `dir`.
    pub fn in_dir(dir: &Path, name: &str) -> Self {
        Self::new(dir.join(name))
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl<T: DeserializeOwned + Default> JsonFile<T> {
    /// The value in the file; `T::default()` if the file is missing, cannot be read or does not hold a valid `T`.
    pub fn load(&self) -> T {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }
}

impl<T: Serialize + Default + PartialEq> JsonFile<T> {
    /// Writes `value` (compact JSON), or removes the file if `value` is `T::default()`. A file that is already
    /// missing counts as removed. On failure the old file is untouched (no temporary file is left behind).
    pub fn save(&self, value: &T) -> io::Result<()> {
        if *value == T::default() {
            return match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let text = serde_json::to_string(value).map_err(io::Error::other)?;
        let opts = ReplaceOptions {
            create_parents: false,
            ..ReplaceOptions::private()
        };
        tangram_base::replace_file(&self.path, text.as_bytes(), opts).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tangram_testutil::TestDir;

    type Map = BTreeMap<String, Vec<String>>;

    fn sample() -> Map {
        let mut m = Map::new();
        m.insert("web".into(), vec!["a".into(), "b".into()]);
        m
    }

    #[test]
    fn missing_file_reads_as_default() {
        let dir = TestDir::new("json-file");
        let f: JsonFile<Map> = JsonFile::in_dir(dir.path(), "x.json");
        assert_eq!(f.load(), Map::new());
        assert_eq!(f.path(), dir.path().join("x.json"));
    }

    #[test]
    fn saved_value_is_read_back_and_compact() {
        let dir = TestDir::new("json-file");
        let f: JsonFile<Map> = JsonFile::in_dir(dir.path(), "x.json");
        f.save(&sample()).unwrap();
        assert_eq!(f.load(), sample());
        let text = std::fs::read_to_string(f.path()).unwrap();
        assert_eq!(text, r#"{"web":["a","b"]}"#);
    }

    #[test]
    fn a_file_written_before_is_read() {
        let dir = TestDir::new("json-file");
        std::fs::write(
            dir.path().join("x.json"),
            "{\n  \"web\": [\"a\", \"b\"]\n}\n",
        )
        .unwrap();
        let f: JsonFile<Map> = JsonFile::in_dir(dir.path(), "x.json");
        assert_eq!(f.load(), sample());
    }

    #[test]
    fn broken_or_wrong_file_reads_as_default() {
        let dir = TestDir::new("json-file");
        let f: JsonFile<Map> = JsonFile::in_dir(dir.path(), "x.json");
        for text in ["{not json", "[1, 2]", "", "{\"web\": 3}"] {
            std::fs::write(f.path(), text).unwrap();
            assert_eq!(f.load(), Map::new(), "{text:?}");
        }
        // Not valid UTF-8 either.
        std::fs::write(f.path(), [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(f.load(), Map::new());
    }

    #[test]
    fn a_broken_file_is_replaced_by_the_next_save() {
        let dir = TestDir::new("json-file");
        let f: JsonFile<Map> = JsonFile::in_dir(dir.path(), "x.json");
        std::fs::write(f.path(), "{not json").unwrap();
        f.save(&sample()).unwrap();
        assert_eq!(f.load(), sample());
    }

    #[test]
    fn default_value_removes_the_file() {
        let dir = TestDir::new("json-file");
        let f: JsonFile<Map> = JsonFile::in_dir(dir.path(), "x.json");
        f.save(&sample()).unwrap();
        assert!(f.path().exists());
        f.save(&Map::new()).unwrap();
        assert!(!f.path().exists());
        // Already gone: still fine.
        f.save(&Map::new()).unwrap();
    }

    #[test]
    fn the_folder_is_not_created_and_nothing_is_left_behind() {
        let dir = TestDir::new("json-file");
        let f: JsonFile<Map> = JsonFile::new(dir.path().join("missing").join("x.json"));
        assert!(f.save(&sample()).is_err());
        assert!(!dir.path().join("missing").exists());
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TestDir::new("json-file");
        let f: JsonFile<Map> = JsonFile::in_dir(dir.path(), "x.json");
        f.save(&sample()).unwrap();
        let mode = std::fs::metadata(f.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
