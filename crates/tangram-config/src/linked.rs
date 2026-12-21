//! Linked connection files: files in the format of `connections.toml` that a team shares (network drive,
//! OneDrive, a Git folder). The list of linked files lives in `connection-files.toml` of the configuration folder,
//! a file of its own so older versions read `settings.toml` and `connections.toml` unchanged.
//!
//! * The connections of a linked file get the id `team:<file id>/<name>` ([`linked_id`]); the file id is made
//!   when the file is linked and never changes, so saved layouts survive renaming the file's block.
//! * Overrides of the user live in the own `connections.toml` under that id (only set fields count); the team
//!   file is never written here.
//! * A password the user stored for such a connection is bound to its target ([`PasswordBinding`]): when the team
//!   file points the connection elsewhere, the password is not sent there.
//!
//! Reading the team files themselves happens off the UI thread ([`crate::LinkedWatcher`]); nothing in here touches
//! a team file.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use tangram_i18n::Text;
use tangram_i18n::t::linked as m;
use toml_edit::{DocumentMut, Item, Table, Value};

use crate::edit::{append_array_table, parse_doc, same_eol, save_error, set_field, write_atomic};
use crate::error::{ConfigIssue, read_error};
use crate::linked_team::TeamKind;
use crate::paths::Paths;
use crate::settings::{push_comment, strip_bom};

/// Start of the id of a connection of a linked file: `team:<file id>/<name>`.
pub const LINKED_PREFIX: &str = "team:";
/// Length of a generated file id.
const FILE_ID_LEN: usize = 8;

/// The id of connection `name` of linked file `file`.
pub fn linked_id(file: &str, name: &str) -> String {
    format!("{LINKED_PREFIX}{file}/{name}")
}

/// File id and connection name of a linked id; `None` for any other name.
pub fn split_linked_id(id: &str) -> Option<(&str, &str)> {
    let head = id.get(..LINKED_PREFIX.len())?;
    if !head.eq_ignore_ascii_case(LINKED_PREFIX) {
        return None;
    }
    let (file, name) = id[LINKED_PREFIX.len()..].split_once('/')?;
    (valid_file_id(file) && !name.is_empty()).then_some((file, name))
}

/// Whether `id` names a connection of a linked file (also an override of one in `connections.toml`).
pub fn is_linked_id(id: &str) -> bool {
    split_linked_id(id).is_some()
}

/// The name to show for a connection id: the connection's own name for a linked one, else the id itself.
pub fn linked_display_name(id: &str) -> &str {
    split_linked_id(id).map_or(id, |(_, name)| name)
}

/// A file id: 1 to 32 characters `a-z`, `0-9`, `-`, `_` (generated ones have [`FILE_ID_LEN`]).
fn valid_file_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// A new file id that none of `taken` has (compared ignoring case).
fn new_file_id(taken: &[&str]) -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    loop {
        // `RandomState` is seeded randomly per process; time and a counter make every call differ.
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        let mut v = h.finish();
        let mut id = String::with_capacity(FILE_ID_LEN);
        for _ in 0..FILE_ID_LEN {
            id.push(char::from(ALPHABET[(v % ALPHABET.len() as u64) as usize]));
            v /= ALPHABET.len() as u64;
        }
        // Starts with a letter (reads better and is never taken for a number).
        if !id.starts_with(|c: char| c.is_ascii_lowercase()) {
            continue;
        }
        if !taken.iter().any(|t| t.eq_ignore_ascii_case(&id)) {
            return id;
        }
    }
}

/// One linked connection file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedFile {
    /// Fixed id, made when the file was linked (part of the ids of its connections).
    pub id: String,
    /// Name of the file's block in the connection lists.
    pub name: String,
    /// As written: may start with `~`, hold environment variables (`%NAME%` on Windows, `$NAME` / `${NAME}`
    /// elsewhere), be a UNC path or be relative to the configuration folder.
    pub path: String,
    /// "Änderungen erlauben": the program may write the file (for whoever maintains it). Off by default.
    pub allow_changes: bool,
    /// The file's block is folded in the connection lists (remembered across starts).
    pub folded: bool,
}

/// A stored password of a connection of a linked file and the target it was stored for
/// (`user@host:port`, for RDP `domain\user@host:port`). The password is used only while the connection still
/// points there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordBinding {
    /// SSH or RDP: a file may have an SSH and an RDP connection of the same name (and so the same id).
    pub kind: TeamKind,
    /// The connection id (`team:<file>/<name>`).
    pub connection: String,
    /// Connection target as `user@host:port` (RDP: `domain\user@host:port`) the password was saved for.
    pub target: String,
}

/// The content of `connection-files.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkedFiles {
    /// The linked files, in the order of the file.
    pub files: Vec<LinkedFile>,
    /// Passwords remembered for connections of linked files.
    pub bindings: Vec<PasswordBinding>,
}

/// Raw form: unknown keys are ignored (a newer version may add some), wrong entries are skipped with a warning.
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawLinked {
    file: Vec<toml::Table>,
    password_target: Vec<toml::Table>,
}

fn text_of(t: &toml::Table, key: &str) -> Option<String> {
    t.get(key)
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl LinkedFiles {
    /// Parses the text of `connection-files.toml`. A syntax error rejects the file; a wrong entry is left out and
    /// reported in the warnings.
    pub fn parse(src: &str, file: &Path) -> Result<(Self, Vec<ConfigIssue>), ConfigIssue> {
        let raw: RawLinked = toml::from_str(src).map_err(|e| {
            crate::error::syntax_error(file, src, e.span().map(|s| s.start), e.message())
        })?;
        let mut out = Self::default();
        let mut warnings = Vec::new();
        for (i, t) in raw.file.iter().enumerate() {
            let id = text_of(t, "id").map(|s| s.to_ascii_lowercase());
            let (Some(id), Some(name), Some(path)) = (id, text_of(t, "name"), text_of(t, "path"))
            else {
                warnings.push(ConfigIssue::new(file, m::registry_entry_incomplete(i + 1)));
                continue;
            };
            if !valid_file_id(&id) || out.files.iter().any(|f| f.id == id) {
                warnings.push(ConfigIssue::new(
                    file,
                    m::registry_bad_id(Text::data(id), i + 1),
                ));
                continue;
            }
            let allow_changes = t
                .get("allow_changes")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            let folded = t
                .get("folded")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            out.files.push(LinkedFile {
                id,
                name,
                path,
                allow_changes,
                folded,
            });
        }
        for t in &raw.password_target {
            // An incomplete binding (also one without a known kind) binds nothing: the password is asked for.
            let kind = text_of(t, "kind").and_then(|k| TeamKind::from_key(&k));
            if let (Some(kind), Some(connection), Some(target)) =
                (kind, text_of(t, "connection"), text_of(t, "target"))
            {
                out.bindings
                    .retain(|b| b.kind != kind || !b.connection.eq_ignore_ascii_case(&connection));
                out.bindings.push(PasswordBinding {
                    kind,
                    connection,
                    target,
                });
            }
        }
        Ok((out, warnings))
    }

    /// Loads `connection-files.toml` of `paths`; a missing file is an empty list. Local file, read at once.
    pub fn load(paths: &Paths) -> Result<(Self, Vec<ConfigIssue>), ConfigIssue> {
        let file = paths.linked_files_file();
        if !file.is_file() {
            return Ok((Self::default(), Vec::new()));
        }
        let raw = std::fs::read_to_string(&file).map_err(|e| read_error(&file, &e))?;
        Self::parse(strip_bom(&raw), &file)
    }

    /// The linked file with id `id` (ignoring case).
    pub fn find(&self, id: &str) -> Option<&LinkedFile> {
        self.files.iter().find(|f| f.id.eq_ignore_ascii_case(id))
    }

    /// The target the stored password of the `kind` connection `id` belongs to.
    pub fn binding(&self, kind: TeamKind, connection: &str) -> Option<&str> {
        self.bindings
            .iter()
            .find(|b| b.kind == kind && b.connection.eq_ignore_ascii_case(connection))
            .map(|b| b.target.as_str())
    }
}

/// The target of an SSH connection as bound to a password: `user@host:port`.
pub fn ssh_binding_target(user: &str, host: &str, port: u16) -> String {
    format!("{user}@{}:{port}", host.to_ascii_lowercase())
}

/// The target of an RDP connection as bound to a password: `domain\user@host:port` (without domain
/// `user@host:port`).
pub fn rdp_binding_target(e: &crate::own::OwnRdp) -> String {
    let user = e.user.as_deref().unwrap_or_default();
    let host = e.host.as_deref().map(str::trim).unwrap_or(&e.name);
    let login = match e.domain.as_deref().filter(|d| !d.is_empty()) {
        Some(d) => format!("{d}\\{user}"),
        None => user.to_owned(),
    };
    format!(
        "{login}@{}:{}",
        host.to_ascii_lowercase(),
        e.port_or_default()
    )
}

/// The name under which the password remembered for RDP connection `entry` ("merken" in the login dialog) is
/// stored: the connection's name, for a connection of a linked file together with its target, so a password
/// remembered for one target is never offered to another one the team file names later.
pub fn rdp_secret_name(entry: &crate::own::OwnRdp) -> String {
    if is_linked_id(&entry.name) {
        format!("{}#{}", entry.name, rdp_binding_target(entry))
    } else {
        entry.name.clone()
    }
}

// ----- paths -------------------------------------------------------------------------------------

/// Expands `path` of a linked file: `~` at the start (the user's home), environment variables (`%NAME%` on
/// Windows, `$NAME` and `${NAME}` elsewhere; unknown ones stay as written) and a relative path against the
/// configuration folder (portable mode). Pure: looks at no file.
pub fn resolve_linked_path(path: &str, config_dir: &Path, home: Option<&Path>) -> PathBuf {
    resolve_with(path, config_dir, home, cfg!(windows), &|k| {
        std::env::var(k).ok()
    })
}

fn resolve_with(
    path: &str,
    config_dir: &Path,
    home: Option<&Path>,
    windows: bool,
    env: &dyn Fn(&str) -> Option<String>,
) -> PathBuf {
    let path = path.trim();
    let expanded = if windows {
        expand_percent(path, env)
    } else {
        expand_dollar(path, env)
    };
    let tilde_rest = expanded
        .strip_prefix('~')
        .filter(|r| r.is_empty() || r.starts_with('/') || (windows && r.starts_with('\\')));
    let p = match (tilde_rest, home) {
        (Some(rest), Some(h)) => h.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(&expanded),
    };
    if is_absolute(&expanded, windows) || (tilde_rest.is_some() && home.is_some()) {
        p
    } else {
        config_dir.join(p)
    }
}

/// Absolute without asking the file system: a drive (`C:\`), a UNC path (`\\server\share`) or a leading `/`.
fn is_absolute(p: &str, windows: bool) -> bool {
    if windows {
        let b = p.as_bytes();
        p.starts_with("\\\\")
            || p.starts_with("//")
            || (b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/'))
    } else {
        p.starts_with('/')
    }
}

fn expand_percent(s: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 && !after[..end].contains(['\\', '/']) => {
                let name = &after[..end];
                match env(name) {
                    Some(v) => out.push_str(&v),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn expand_dollar(s: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('$') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let (name, used, raw_len) = if let Some(inner) = after.strip_prefix('{') {
            match inner.find('}') {
                Some(end) => (&inner[..end], true, end + 2),
                None => ("", false, 0),
            }
        } else {
            let end = after.find(|c: char| !is_name(c)).unwrap_or(after.len());
            (&after[..end], end > 0, end)
        };
        match (used, env(name)) {
            (true, Some(v)) if !name.is_empty() => {
                out.push_str(&v);
                rest = &after[raw_len..];
            }
            _ => {
                out.push('$');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

// ----- writing `connection-files.toml` -------------------------------------------------------------

fn header() -> String {
    let mut s = String::new();
    push_comment(&mut s, &m::file_header());
    s
}

/// What an edit of `connection-files.toml` did.
enum Change {
    None,
    Doc,
    Append(&'static str, Table),
}

/// Applies `f` to the lossless document of `connection-files.toml` and writes it atomically; comments and entries
/// the change does not touch stay as they are. A file with a syntax error is not changed.
fn edit(
    paths: &Paths,
    f: impl FnOnce(&mut DocumentMut) -> Result<Change, ConfigIssue>,
) -> Result<bool, ConfigIssue> {
    let file = paths.linked_files_file();
    let (src, bom) = if file.is_file() {
        let raw = std::fs::read_to_string(&file).map_err(|e| read_error(&file, &e))?;
        let text = strip_bom(&raw).to_string();
        LinkedFiles::parse(&text, &file)?;
        let bom = text.len() != raw.len();
        (text, bom)
    } else {
        (header(), false)
    };
    let mut doc = parse_doc(&src, &file)?;
    let new = match f(&mut doc).map_err(|mut e| {
        e.file = file.clone();
        e
    })? {
        Change::None => return Ok(false),
        Change::Doc => same_eol(&src, doc.to_string()),
        Change::Append(key, t) => append_array_table(&src, &[key], t),
    };
    LinkedFiles::parse(&new, &file)?;
    let out = if bom { format!("\u{feff}{new}") } else { new };
    write_atomic(&file, &out).map_err(|e| save_error(&file, m::what_linked_files(), &e))?;
    Ok(true)
}

fn str_of<'a>(t: &'a Table, key: &str) -> &'a str {
    t.get(key).and_then(Item::as_str).unwrap_or_default().trim()
}

/// The `[[file]]` table with id `id`.
fn file_table<'a>(doc: &'a mut DocumentMut, id: &str) -> Option<&'a mut Table> {
    let list = doc.get_mut("file")?.as_array_of_tables_mut()?;
    let i = list
        .iter()
        .position(|t| str_of(t, "id").eq_ignore_ascii_case(id))?;
    list.get_mut(i)
}

fn unknown(id: &str) -> ConfigIssue {
    ConfigIssue::new("", m::registry_unknown_id(Text::data(id.to_owned())))
}

/// Links a file: a new entry with a new id at the end of the list. Returns it.
pub fn add_linked_file(
    paths: &Paths,
    name: &str,
    path: &str,
    allow_changes: bool,
) -> Result<LinkedFile, ConfigIssue> {
    let mut made = None;
    edit(paths, |doc| {
        if doc
            .get("file")
            .is_some_and(|i| i.as_array_of_tables().is_none())
        {
            return Err(ConfigIssue::new("", m::registry_unusual_form()));
        }
        let taken: Vec<String> = doc
            .get("file")
            .and_then(Item::as_array_of_tables)
            .map(|l| l.iter().map(|t| str_of(t, "id").to_owned()).collect())
            .unwrap_or_default();
        let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
        let entry = LinkedFile {
            id: new_file_id(&taken),
            name: name.trim().to_owned(),
            path: path.trim().to_owned(),
            allow_changes,
            folded: false,
        };
        let mut t = Table::new();
        set_field(&mut t, "id", Some(Value::from(entry.id.as_str())));
        set_field(&mut t, "name", Some(Value::from(entry.name.as_str())));
        set_field(&mut t, "path", Some(Value::from(entry.path.as_str())));
        set_field(&mut t, "allow_changes", Some(Value::from(allow_changes)));
        made = Some(entry);
        Ok(Change::Append("file", t))
    })?;
    made.ok_or_else(|| ConfigIssue::new(paths.linked_files_file(), m::registry_unusual_form()))
}

/// Changes one field of linked file `id`.
fn set_file_field(paths: &Paths, id: &str, key: &str, value: Value) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        let t = file_table(doc, id).ok_or_else(|| unknown(id))?;
        set_field(t, key, Some(value));
        Ok(Change::Doc)
    })
    .map(|_| ())
}

/// Renames the block of linked file `id` (its connections keep their ids).
pub fn rename_linked_file(paths: &Paths, id: &str, name: &str) -> Result<(), ConfigIssue> {
    set_file_field(paths, id, "name", Value::from(name.trim()))
}

/// Points linked file `id` to another path.
pub fn set_linked_file_path(paths: &Paths, id: &str, path: &str) -> Result<(), ConfigIssue> {
    set_file_field(paths, id, "path", Value::from(path.trim()))
}

/// Switches "Änderungen erlauben" of linked file `id`.
pub fn set_linked_file_allow_changes(
    paths: &Paths,
    id: &str,
    allow: bool,
) -> Result<(), ConfigIssue> {
    set_file_field(paths, id, "allow_changes", Value::from(allow))
}

/// Folds or unfolds the block of linked file `id` in the connection lists (`folded = true`; unfolded the key goes).
pub fn set_linked_file_folded(paths: &Paths, id: &str, folded: bool) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        let t = file_table(doc, id).ok_or_else(|| unknown(id))?;
        let now = t.get("folded").and_then(Item::as_bool).unwrap_or(false);
        if now == folded {
            return Ok(Change::None);
        }
        set_field(t, "folded", folded.then(|| Value::from(true)));
        Ok(Change::Doc)
    })
    .map(|_| ())
}

/// Unlinks file `id` (the file itself stays). Returns whether it was linked. Overrides in `connections.toml`
/// and password bindings stay but no longer apply: linking the file again gives it a new id, so they never come
/// back. (Passwords remembered in the secret store for its RDP connections are the caller's to delete.)
pub fn remove_linked_file(paths: &Paths, id: &str) -> Result<bool, ConfigIssue> {
    edit(paths, |doc| {
        let Some(list) = doc.get_mut("file").and_then(Item::as_array_of_tables_mut) else {
            return Ok(Change::None);
        };
        let Some(i) = list
            .iter()
            .position(|t| str_of(t, "id").eq_ignore_ascii_case(id))
        else {
            return Ok(Change::None);
        };
        list.remove(i);
        if list.is_empty() {
            doc.remove("file");
        }
        Ok(Change::Doc)
    })
}

/// Moves linked file `id` to position `to` of the list (0 = first; past the end = last).
pub fn move_linked_file(paths: &Paths, id: &str, to: usize) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        let list = doc
            .get_mut("file")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or_else(|| unknown(id))?;
        let from = list
            .iter()
            .position(|t| str_of(t, "id").eq_ignore_ascii_case(id))
            .ok_or_else(|| unknown(id))?;
        let to = to.min(list.len() - 1);
        if from == to {
            return Ok(Change::None);
        }
        // The tables keep their places in the text; only which table stands at which place changes.
        let positions: Vec<Option<isize>> = list.iter().map(Table::position).collect();
        let mut tables: Vec<Table> = list.iter().cloned().collect();
        let t = tables.remove(from);
        tables.insert(to, t);
        list.clear();
        for (mut t, pos) in tables.into_iter().zip(positions) {
            t.set_position(pos);
            list.push(t);
        }
        Ok(Change::Doc)
    })
    .map(|_| ())
}

/// Binds the stored password of the `kind` connection `connection` (`team:<file>/<name>`) to `target` (see
/// [`ssh_binding_target`], [`rdp_binding_target`]; `Connections::password_target` gives the current one).
/// `None` removes the binding. SSH and RDP connections of the same name are bound separately.
pub fn bind_password(
    paths: &Paths,
    kind: TeamKind,
    connection: &str,
    target: Option<&str>,
) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        let list = doc
            .get_mut("password_target")
            .and_then(Item::as_array_of_tables_mut);
        let found = list.and_then(|l| {
            let i = l.iter().position(|t| {
                str_of(t, "kind") == kind.key()
                    && str_of(t, "connection").eq_ignore_ascii_case(connection)
            })?;
            Some((l, i))
        });
        match (found, target) {
            (Some((l, i)), Some(target)) => {
                let t = l.get_mut(i).ok_or_else(|| unknown(connection))?;
                if str_of(t, "target") == target {
                    return Ok(Change::None);
                }
                set_field(t, "target", Some(Value::from(target)));
                Ok(Change::Doc)
            }
            (Some((l, i)), None) => {
                l.remove(i);
                if l.is_empty() {
                    doc.remove("password_target");
                }
                Ok(Change::Doc)
            }
            (None, Some(target)) => {
                if doc
                    .get("password_target")
                    .is_some_and(|i| i.as_array_of_tables().is_none())
                {
                    return Err(ConfigIssue::new("", m::registry_unusual_form()));
                }
                let mut t = Table::new();
                set_field(&mut t, "kind", Some(Value::from(kind.key())));
                set_field(&mut t, "connection", Some(Value::from(connection)));
                set_field(&mut t, "target", Some(Value::from(target)));
                Ok(Change::Append("password_target", t))
            }
            (None, None) => Ok(Change::None),
        }
    })
    .map(|_| ())
}

#[cfg(test)]
#[path = "linked_tests.rs"]
mod tests;
