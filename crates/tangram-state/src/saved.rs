//! Saved workspaces and tabs: named parts of the session ([`Session::export_window`],
//! [`Session::export_tab`]) that the user stores and loads again.
//!
//! One JSON file per entry in `<config folder>/workspaces/` or `<config folder>/tabs/` (the config
//! folder follows the portable mode). The file holds the name as typed and the part, serialised like
//! `session.json`; the file name is derived from the name (characters Windows does not allow are
//! replaced). Reading is tolerant: unknown fields are ignored, missing ones get defaults, a file that
//! cannot be read at all is left alone and reported. No terminal content is stored.
//!
//! [`Session::export_window`]: tangram_layout::Session::export_window
//! [`Session::export_tab`]: tangram_layout::Session::export_tab

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tangram_layout::{Problem, Session};

use crate::error::{IoAction, StateError};
use crate::fsutil::write_atomic;

/// Format version written into every file (`format`).
pub const SAVED_FORMAT: u32 = 1;

/// Longest name kept in a file name (characters); longer names are cut there.
const MAX_FILE_STEM: usize = 60;

/// What an entry holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SavedKind {
    /// All tabs of a window ("Workspace speichern unter …"); loading opens a new window.
    Workspace,
    /// One tab ("Tab speichern unter …"); loading adds it to the active window.
    Tab,
}

impl SavedKind {
    fn folder(self) -> &'static str {
        match self {
            Self::Workspace => "workspaces",
            Self::Tab => "tabs",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Tab => "tab",
        }
    }
}

/// One saved entry as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedEntry {
    /// The name as the user typed it.
    pub name: String,
    /// The file it is stored in.
    pub file: PathBuf,
}

/// A file of a saved entry that could not be read (left as it is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    /// The file that could not be read.
    pub file: PathBuf,
    /// The parser's or the system's description (English).
    pub why: String,
}

/// Errors of the saved entries.
#[derive(Debug)]
pub enum SavedError {
    /// A file operation failed.
    Io(StateError),
    /// The file of the entry cannot be read as a saved entry (any more).
    Unreadable(Unreadable),
    /// There is no entry with this name (any more).
    NotFound(String),
}

impl std::fmt::Display for SavedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Unreadable(u) => write!(f, "{} is unreadable: {}", u.file.display(), u.why),
            Self::NotFound(n) => write!(f, "there is no saved entry named {n:?}"),
        }
    }
}

impl std::error::Error for SavedError {}

impl From<StateError> for SavedError {
    fn from(e: StateError) -> Self {
        Self::Io(e)
    }
}

/// A loaded entry.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedPart {
    /// The part, passed through [`Session::repair`].
    pub session: Session,
    /// The file was written by a newer program version (fields may be ignored).
    pub newer: bool,
}

/// The file content.
#[derive(Serialize, Deserialize)]
struct SavedFile {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    /// Seconds since 1970 (UTC) when it was saved; informational.
    #[serde(default)]
    saved: u64,
    #[serde(default)]
    session: Session,
}

/// Only the head of a file, for listing (the part is skipped).
#[derive(Deserialize)]
struct Head {
    #[serde(default)]
    name: String,
}

/// The saved workspaces and tabs below one config folder. The lists are read once by
/// [`SavedStore::open`] and kept up to date by the methods.
#[derive(Debug, Clone)]
pub struct SavedStore {
    root: PathBuf,
    workspaces: Vec<SavedEntry>,
    tabs: Vec<SavedEntry>,
    unreadable: Vec<Unreadable>,
}

/// Whether two names count as the same entry: case is ignored on every system (as in Windows file
/// names), so a list never holds "alpha" and "Alpha" side by side.
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl SavedStore {
    /// Reads the lists of `config_dir` (missing folders: empty lists). Never fails: unreadable files
    /// are listed in [`SavedStore::unreadable`].
    pub fn open(config_dir: impl Into<PathBuf>) -> Self {
        let mut s = Self {
            root: config_dir.into(),
            workspaces: Vec::new(),
            tabs: Vec::new(),
            unreadable: Vec::new(),
        };
        for kind in [SavedKind::Workspace, SavedKind::Tab] {
            let (list, bad) = scan(&s.dir(kind));
            *s.list_mut(kind) = list;
            s.unreadable.extend(bad);
        }
        s
    }

    fn dir(&self, kind: SavedKind) -> PathBuf {
        self.root.join(kind.folder())
    }

    fn list_mut(&mut self, kind: SavedKind) -> &mut Vec<SavedEntry> {
        match kind {
            SavedKind::Workspace => &mut self.workspaces,
            SavedKind::Tab => &mut self.tabs,
        }
    }

    /// The entries of `kind`, sorted by name (case ignored).
    pub fn list(&self, kind: SavedKind) -> &[SavedEntry] {
        match kind {
            SavedKind::Workspace => &self.workspaces,
            SavedKind::Tab => &self.tabs,
        }
    }

    /// Files found by [`SavedStore::open`] that could not be read (left untouched).
    pub fn unreadable(&self) -> &[Unreadable] {
        &self.unreadable
    }

    /// The entry of `kind` named `name` (case ignored).
    pub fn find(&self, kind: SavedKind, name: &str) -> Option<&SavedEntry> {
        self.list(kind).iter().find(|e| same_name(&e.name, name))
    }

    /// Loads entry `name`.
    pub fn load(&self, kind: SavedKind, name: &str) -> Result<LoadedPart, SavedError> {
        let entry = self
            .find(kind, name)
            .ok_or_else(|| SavedError::NotFound(name.to_owned()))?;
        let data = fs::read(&entry.file)
            .map_err(|e| SavedError::Io(StateError::io(IoAction::Read, &entry.file, e)))?;
        let file: SavedFile = serde_json::from_slice(&data).map_err(|e| {
            SavedError::Unreadable(Unreadable {
                file: entry.file.clone(),
                why: e.to_string(),
            })
        })?;
        let mut session = file.session;
        let problems = session.repair();
        let newer = file.format > SAVED_FORMAT
            || problems
                .iter()
                .any(|p| matches!(p, Problem::NewerVersion(_)));
        Ok(LoadedPart { session, newer })
    }

    /// Saves `part` as `name`, replacing an entry of that name (case ignored).
    pub fn save(&mut self, kind: SavedKind, name: &str, part: &Session) -> Result<(), SavedError> {
        let name = name.trim();
        let old = self.find(kind, name).map(|e| e.file.clone());
        let file = match &old {
            Some(f) => f.clone(),
            None => self.free_file(kind, name, None)?,
        };
        self.write(kind, name, part, &file)?;
        let list = self.list_mut(kind);
        list.retain(|e| !same_name(&e.name, name));
        list.push(SavedEntry {
            name: name.to_owned(),
            file,
        });
        sort(list);
        Ok(())
    }

    /// Renames entry `old` to `new`; an other entry named `new` is replaced (the caller asks first).
    pub fn rename(&mut self, kind: SavedKind, old: &str, new: &str) -> Result<(), SavedError> {
        let new = new.trim();
        let entry = self
            .find(kind, old)
            .cloned()
            .ok_or_else(|| SavedError::NotFound(old.to_owned()))?;
        // Only the name changes: everything else of the file stays as it is (also fields of
        // other versions).
        let data = fs::read(&entry.file)
            .map_err(|e| SavedError::Io(StateError::io(IoAction::Read, &entry.file, e)))?;
        let unreadable = |why: String| {
            SavedError::Unreadable(Unreadable {
                file: entry.file.clone(),
                why,
            })
        };
        let mut value: serde_json::Value =
            serde_json::from_slice(&data).map_err(|e| unreadable(e.to_string()))?;
        let obj = value
            .as_object_mut()
            .ok_or_else(|| unreadable("not an object".to_owned()))?;
        obj.insert("name".to_owned(), serde_json::Value::String(new.to_owned()));
        let data = serde_json::to_vec_pretty(&value).map_err(StateError::Serialize)?;
        // Another entry named `new` goes first (its file may be the one `new` maps to).
        let other = self
            .find(kind, new)
            .filter(|e| !paths_equal(&e.file, &entry.file))
            .cloned();
        if let Some(o) = &other {
            remove(&o.file)?;
        }
        let file = self.free_file(kind, new, Some(&entry.file))?;
        write_atomic(&file, &data)?;
        if !paths_equal(&file, &entry.file) {
            remove(&entry.file)?;
        }
        let list = self.list_mut(kind);
        list.retain(|e| {
            !paths_equal(&e.file, &entry.file)
                && other
                    .as_ref()
                    .is_none_or(|o| !paths_equal(&o.file, &e.file))
        });
        list.push(SavedEntry {
            name: new.to_owned(),
            file,
        });
        sort(list);
        Ok(())
    }

    /// Deletes entry `name` (its file).
    pub fn delete(&mut self, kind: SavedKind, name: &str) -> Result<(), SavedError> {
        let entry = self
            .find(kind, name)
            .cloned()
            .ok_or_else(|| SavedError::NotFound(name.to_owned()))?;
        remove(&entry.file)?;
        self.list_mut(kind).retain(|e| e.file != entry.file);
        Ok(())
    }

    fn write(
        &self,
        kind: SavedKind,
        name: &str,
        part: &Session,
        file: &Path,
    ) -> Result<(), SavedError> {
        let dir = self.dir(kind);
        tangram_base::create_private_dirs(&dir)
            .map_err(|e| StateError::io(IoAction::Create, &dir, e))?;
        let content = SavedFile {
            format: SAVED_FORMAT,
            kind: kind.tag().to_owned(),
            name: name.to_owned(),
            saved: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            session: part.clone(),
        };
        let data = serde_json::to_vec_pretty(&content).map_err(StateError::Serialize)?;
        write_atomic(file, &data)?;
        Ok(())
    }

    /// A file for `name` that no other entry (and no other file) uses; `own` may be reused.
    fn free_file(
        &self,
        kind: SavedKind,
        name: &str,
        own: Option<&Path>,
    ) -> Result<PathBuf, SavedError> {
        let dir = self.dir(kind);
        let stem = file_stem(name);
        for n in 1..10_000u32 {
            let candidate = if n == 1 {
                dir.join(format!("{stem}.json"))
            } else {
                dir.join(format!("{stem} ({n}).json"))
            };
            let mine = own.is_some_and(|o| paths_equal(o, &candidate));
            if mine || !candidate.exists() {
                return Ok(candidate);
            }
        }
        Err(SavedError::Io(StateError::io(
            IoAction::Create,
            &dir,
            std::io::Error::from(std::io::ErrorKind::AlreadyExists),
        )))
    }
}

/// Lists the entries of folder `dir` (`*.json`), sorted by name; unreadable files separately.
fn scan(dir: &Path) -> (Vec<SavedEntry>, Vec<Unreadable>) {
    let mut list = Vec::new();
    let mut bad = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return (list, bad);
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") || !path.is_file() {
            continue;
        }
        let head = fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|d| serde_json::from_slice::<Head>(&d).map_err(|e| e.to_string()));
        match head {
            Ok(h) => {
                // A file without a name (written by hand) is listed under its file name.
                let name = if h.name.trim().is_empty() {
                    path.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    h.name.trim().to_owned()
                };
                // Two files with the same name: the first one counts.
                if !list.iter().any(|x: &SavedEntry| same_name(&x.name, &name)) {
                    list.push(SavedEntry { name, file: path });
                }
            }
            Err(why) => bad.push(Unreadable { file: path, why }),
        }
    }
    sort(&mut list);
    (list, bad)
}

fn sort(list: &mut [SavedEntry]) {
    list.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn remove(file: &Path) -> Result<(), SavedError> {
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(SavedError::Io(StateError::io(IoAction::Remove, file, e))),
    }
}

/// Whether two paths name the same file: the file system of Windows (and macOS) ignores case, the
/// usual Linux file systems do not.
fn paths_equal(a: &Path, b: &Path) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// The file name (without extension) for an entry name: characters that are not allowed in file
/// names on Windows (and control characters) become `_`, trailing dots and spaces go, names the
/// system reserves (`CON`, `COM1`, ...) get a `_` in front, long names are cut.
pub fn file_stem(name: &str) -> String {
    let mut s: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .take(MAX_FILE_STEM)
        .collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
    }
    if s.is_empty() {
        s.push('_');
    }
    let upper = s.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && upper[3..].chars().all(|c| c.is_ascii_digit()));
    if reserved {
        s.insert(0, '_');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::{BlockSpec, Session};
    use tangram_testutil::TestDir;

    fn part(name: &str) -> Session {
        let mut s = Session::new();
        s.new_window(Some(name), BlockSpec::terminal("pwsh"));
        s
    }

    #[test]
    fn save_list_load_rename_delete() {
        let dir = TestDir::new("state");
        let mut store = SavedStore::open(dir.path());
        assert!(store.list(SavedKind::Workspace).is_empty());
        store
            .save(SavedKind::Workspace, " Prod: web ", &part("a"))
            .unwrap();
        store
            .save(SavedKind::Workspace, "alpha", &part("b"))
            .unwrap();
        store.save(SavedKind::Tab, "Logs", &part("c")).unwrap();
        let names =
            |s: &SavedStore, k| s.list(k).iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&store, SavedKind::Workspace), ["alpha", "Prod: web"]);
        assert_eq!(names(&store, SavedKind::Tab), ["Logs"]);
        assert!(
            dir.path()
                .join("workspaces")
                .join("Prod_ web.json")
                .is_file()
        );

        // Read again from disk: the same lists.
        let again = SavedStore::open(dir.path());
        assert_eq!(names(&again, SavedKind::Workspace), ["alpha", "Prod: web"]);
        let loaded = again.load(SavedKind::Workspace, "prod: WEB").unwrap();
        assert_eq!(loaded.session, part("a"));
        assert!(!loaded.newer);

        // Overwrite (case ignored): still one entry, new content, the name as typed now.
        store
            .save(SavedKind::Workspace, "ALPHA", &part("z"))
            .unwrap();
        assert_eq!(names(&store, SavedKind::Workspace), ["ALPHA", "Prod: web"]);
        assert_eq!(
            store.load(SavedKind::Workspace, "alpha").unwrap().session,
            part("z")
        );

        // Rename; onto an existing name replaces it.
        store
            .rename(SavedKind::Workspace, "Prod: web", "Web")
            .unwrap();
        assert_eq!(names(&store, SavedKind::Workspace), ["ALPHA", "Web"]);
        store.rename(SavedKind::Workspace, "Web", "alpha").unwrap();
        assert_eq!(names(&store, SavedKind::Workspace), ["alpha"]);
        assert_eq!(
            store.load(SavedKind::Workspace, "alpha").unwrap().session,
            part("a")
        );
        let files = |d: &TestDir| fs::read_dir(d.path().join("workspaces")).unwrap().count();
        assert_eq!(files(&dir), 1);
        // Only the case changes: still one file, on every file system.
        store
            .rename(SavedKind::Workspace, "alpha", "Alpha")
            .unwrap();
        assert_eq!(names(&store, SavedKind::Workspace), ["Alpha"]);
        assert_eq!(files(&dir), 1);
        assert_eq!(
            names(&SavedStore::open(dir.path()), SavedKind::Workspace),
            ["Alpha"]
        );
        assert_eq!(
            store.load(SavedKind::Workspace, "ALPHA").unwrap().session,
            part("a")
        );

        store.delete(SavedKind::Workspace, "alpha").unwrap();
        assert!(store.list(SavedKind::Workspace).is_empty());
        assert_eq!(files(&dir), 0);
        assert!(matches!(
            store.load(SavedKind::Workspace, "alpha"),
            Err(SavedError::NotFound(_))
        ));
        assert_eq!(
            names(&SavedStore::open(dir.path()), SavedKind::Tab),
            ["Logs"]
        );
    }

    #[test]
    fn names_differing_only_in_case_are_one_entry() {
        let dir = TestDir::new("state");
        let files = || fs::read_dir(dir.path().join("tabs")).unwrap().count();
        let mut store = SavedStore::open(dir.path());
        store.save(SavedKind::Tab, "logs", &part("1")).unwrap();
        // Saving under another case overwrites the same entry and file.
        store.save(SavedKind::Tab, "LOGS", &part("2")).unwrap();
        assert_eq!(store.list(SavedKind::Tab).len(), 1);
        assert_eq!(files(), 1);
        let again = SavedStore::open(dir.path());
        assert_eq!(again.list(SavedKind::Tab).len(), 1);
        assert_eq!(again.list(SavedKind::Tab)[0].name, "LOGS");
        assert_eq!(
            again.load(SavedKind::Tab, "Logs").unwrap().session,
            part("2")
        );
        // Renaming another entry onto it (other case) replaces it: one entry, one file.
        store.save(SavedKind::Tab, "Other", &part("3")).unwrap();
        assert_eq!(files(), 2);
        store.rename(SavedKind::Tab, "other", "Logs").unwrap();
        assert_eq!(store.list(SavedKind::Tab).len(), 1);
        assert_eq!(files(), 1);
        let again = SavedStore::open(dir.path());
        assert_eq!(again.list(SavedKind::Tab)[0].name, "Logs");
        assert_eq!(
            again.load(SavedKind::Tab, "LOGS").unwrap().session,
            part("3")
        );
        // Deleting under another case removes the file.
        store.delete(SavedKind::Tab, "lOgS").unwrap();
        assert_eq!(files(), 0);
        assert!(SavedStore::open(dir.path()).list(SavedKind::Tab).is_empty());
    }

    #[test]
    fn names_that_map_to_the_same_file_get_their_own() {
        let dir = TestDir::new("state");
        let mut store = SavedStore::open(dir.path());
        store.save(SavedKind::Tab, "a/b", &part("1")).unwrap();
        store.save(SavedKind::Tab, "a:b", &part("2")).unwrap();
        assert_eq!(store.list(SavedKind::Tab).len(), 2);
        assert_eq!(
            store.load(SavedKind::Tab, "a/b").unwrap().session,
            part("1")
        );
        assert_eq!(
            store.load(SavedKind::Tab, "a:b").unwrap().session,
            part("2")
        );
        assert_eq!(SavedStore::open(dir.path()).list(SavedKind::Tab).len(), 2);
    }

    #[test]
    fn file_names() {
        assert_eq!(file_stem("Prod <eu>?"), "Prod _eu__");
        assert_eq!(file_stem("  dots... "), "dots");
        assert_eq!(file_stem("con"), "_con");
        assert_eq!(file_stem("COM1.txt"), "_COM1.txt");
        assert_eq!(file_stem("Computer"), "Computer");
        assert_eq!(file_stem(""), "_");
        assert_eq!(file_stem(&"x".repeat(200)).len(), MAX_FILE_STEM);
    }

    #[test]
    fn old_and_odd_files_are_read_tolerantly() {
        let dir = TestDir::new("state");
        let ws = dir.path().join("workspaces");
        fs::create_dir_all(&ws).unwrap();
        // Another version: unknown fields, newer format, unknown block kind.
        fs::write(
            ws.join("future.json"),
            r#"{"format": 7, "name": "Future", "colour": 3, "session": {"version": 1,
                "windows": [{"id": 1, "tabs": [{"id": 2, "name": "T", "layout": {"root": {"leaf": 3}}}]}],
                "blocks": [{"id": 3, "spec": {"type": "hologram"}}]}}"#,
        )
        .unwrap();
        // Written by hand without a name: listed by its file name.
        fs::write(ws.join("hand.json"), r#"{"session": {}}"#).unwrap();
        // Broken: reported, left alone.
        fs::write(ws.join("broken.json"), "{ not json").unwrap();
        // Other files are ignored.
        fs::write(ws.join("notes.txt"), "x").unwrap();
        let store = SavedStore::open(dir.path());
        let names: Vec<_> = store
            .list(SavedKind::Workspace)
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["Future", "hand"]);
        assert_eq!(store.unreadable().len(), 1);
        assert!(ws.join("broken.json").is_file());
        let f = store.load(SavedKind::Workspace, "Future").unwrap();
        assert!(f.newer);
        assert_eq!(f.session.blocks.values().next(), Some(&BlockSpec::Unknown));
        let h = store.load(SavedKind::Workspace, "hand").unwrap();
        assert!(h.session.windows.is_empty());
    }
}
