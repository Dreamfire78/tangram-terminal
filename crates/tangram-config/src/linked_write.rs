//! Writing a linked connection file (only when the user allowed changes for it). Several people may use the
//! file at once, so every write:
//!
//! * reads the file again right before writing and changes only the entries asked for, in the lossless document:
//!   comments, order, other entries and fields this version does not know stay as they are;
//! * refuses an entry a colleague changed since the edit began (the state the edit is based on differs from the
//!   file): it is reported with the state now in the file, never overwritten;
//! * never writes a stored password (`password_secret`, `passphrase_secret`);
//! * replaces the file atomically (a temporary file in the same folder, put in its place) and only if the file
//!   did not change between reading and replacing (otherwise it starts again); the file keeps its access rights
//!   (Windows: `ReplaceFileW`; Unix: group and mode), else nothing is replaced; a symbolic link stays a link and
//!   the file it points to is replaced;
//! * refuses an entry whose name more than one table of the file uses.
//!
//! The calls block while the file does not answer (network drive): never call them on the UI thread.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use tangram_i18n::Text;
use tangram_i18n::t::linked as lm;
use tangram_i18n::t::teamwrite as m;
use toml_edit::{DocumentMut, Item, Table};

use crate::edit::{append_array_table, same_eol};
use crate::linked_team::{MAX_TEAM_FILE_SIZE, TeamFile, TeamKind, TeamSyntax, parse_team_file};
use crate::own::{OwnRdp, OwnSsh, fill_rdp, fill_ssh};
use crate::settings::{push_comment, strip_bom};

/// Fields that name a stored password: never written into a linked file.
const SECRET_KEYS: &[&str] = &["password_secret", "passphrase_secret"];

/// How often a write starts again when the file changes between reading and replacing it.
const ATTEMPTS: usize = 3;

/// One connection of a linked file.
#[derive(Debug, Clone, PartialEq)]
pub enum TeamEntry {
    Ssh(OwnSsh),
    Rdp(OwnRdp),
}

impl TeamEntry {
    pub fn kind(&self) -> TeamKind {
        match self {
            Self::Ssh(_) => TeamKind::Ssh,
            Self::Rdp(_) => TeamKind::Rdp,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Ssh(e) => &e.name,
            Self::Rdp(e) => &e.name,
        }
    }

    /// The same entry under another name.
    pub fn with_name(mut self, name: &str) -> Self {
        match &mut self {
            Self::Ssh(e) => e.name = name.to_owned(),
            Self::Rdp(e) => e.name = name.to_owned(),
        }
        self
    }

    /// Where the connection points, as data for messages: `user@host:port` (without the parts not set).
    pub fn target_text(&self) -> String {
        let (user, host, port, name) = match self {
            Self::Ssh(e) => (e.user.as_deref(), e.host.as_deref(), e.port, &e.name),
            Self::Rdp(e) => (e.user.as_deref(), e.host.as_deref(), e.port, &e.name),
        };
        let mut s = String::new();
        if let Some(u) = user.filter(|u| !u.is_empty()) {
            s.push_str(u);
            s.push('@');
        }
        s.push_str(host.filter(|h| !h.trim().is_empty()).unwrap_or(name));
        if let Some(p) = port {
            s.push_str(&format!(":{p}"));
        }
        s
    }

    /// The entry as it is taken from a linked file: without stored passwords.
    fn without_secrets(&self) -> Self {
        match self {
            Self::Ssh(e) => Self::Ssh(OwnSsh {
                password_secret: None,
                passphrase_secret: None,
                ..e.clone()
            }),
            Self::Rdp(e) => Self::Rdp(OwnRdp {
                password_secret: None,
                ..e.clone()
            }),
        }
    }

    /// The entry `name` of `kind` in what was read from a file.
    fn find(file: &TeamFile, kind: TeamKind, name: &str) -> Option<Self> {
        match kind {
            TeamKind::Ssh => file.find_ssh(name).cloned().map(Self::Ssh),
            TeamKind::Rdp => file.find_rdp(name).cloned().map(Self::Rdp),
        }
    }
}

/// What an own connection takes along into a linked file ("In Verbindungsdatei kopieren"): never stored
/// passwords, never the program's answers (remote helper, durable sessions; they stay personal), and the user
/// name and key file only when asked to (they are often personal).
pub fn team_copy_of_ssh(e: &OwnSsh, with_user: bool, with_key: bool) -> OwnSsh {
    OwnSsh {
        user: e.user.clone().filter(|_| with_user),
        identity_file: e.identity_file.clone().filter(|_| with_key),
        password_secret: None,
        passphrase_secret: None,
        helper: None,
        helper_update: None,
        durable: None,
        durable_orphan: None,
        ..e.clone()
    }
}

/// Like [`team_copy_of_ssh`] for an RDP connection (it has no key file).
pub fn team_copy_of_rdp(e: &OwnRdp, with_user: bool) -> OwnRdp {
    OwnRdp {
        user: e.user.clone().filter(|_| with_user),
        password_secret: None,
        ..e.clone()
    }
}

/// One change of a linked file.
// A handful of these live for one write only: boxing would just make them harder to build and match.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum TeamChange {
    /// A new connection; refused when the file has one of that kind and name.
    Add(TeamEntry),
    /// Changes connection `base` (as read when the edit began) to `entry` (another name renames it). Refused when
    /// the file holds something else under that name by now, or when the new name is taken.
    Change { base: TeamEntry, entry: TeamEntry },
    /// Deletes connection `base` (as read when the user chose to delete it). Refused when it changed meanwhile.
    Remove(TeamEntry),
    /// Replaces the connection of that kind and name, whatever it holds, or adds it ("Ersetzen" when copying).
    Put(TeamEntry),
}

impl TeamChange {
    fn entry(&self) -> &TeamEntry {
        match self {
            Self::Add(e) | Self::Remove(e) | Self::Put(e) => e,
            Self::Change { entry, .. } => entry,
        }
    }
}

/// Why one change was not made (the others are).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum TeamRefusal {
    /// A colleague changed (`now`) or removed (`None`) the connection since the edit began.
    Changed {
        kind: TeamKind,
        name: String,
        now: Option<TeamEntry>,
    },
    /// The file already has a connection of that kind and name.
    NameTaken { kind: TeamKind, name: String },
    /// The file has several connections of that kind and name: it is not clear which one is meant.
    Ambiguous { kind: TeamKind, name: String },
}

impl TeamRefusal {
    /// The explanation for the user, with the state now in the file.
    pub fn text(&self) -> Text {
        let d = |s: &str| Text::data(s.to_owned());
        match self {
            Self::Changed {
                name,
                now: Some(now),
                ..
            } => m::changed(d(name), d(&now.target_text())),
            Self::Changed {
                name, now: None, ..
            } => m::gone(d(name)),
            Self::NameTaken { name, .. } => m::name_taken(d(name)),
            Self::Ambiguous { name, .. } => m::ambiguous(d(name)),
        }
    }
}

/// What a write did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamWriteReport {
    /// The changes made (kind and name as asked for).
    pub done: Vec<(TeamKind, String)>,
    pub refused: Vec<TeamRefusal>,
}

/// Why a linked file was not written at all.
#[derive(Debug, Clone, PartialEq)]
pub enum TeamWriteError {
    /// The file is write-protected.
    ReadOnly,
    /// There is no file (any more) at the path.
    Missing,
    /// The path names something other than a file.
    NotAFile,
    /// A new file was to be made, but there is one already.
    Exists,
    TooLarge(u64),
    /// The file cannot be read as a whole; it is not changed.
    Syntax(TeamSyntax),
    /// `ssh` or `rdp` is not a list of tables: entries cannot be changed safely.
    UnusualForm(TeamKind),
    /// The file kept changing while it was written (others write at the same time).
    Busy,
    /// Reading or writing failed (the system's message, as data).
    Io(String),
    /// The new file could not get the access rights of the old one (nothing was replaced; the OS's message).
    Rights(String),
}

impl TeamWriteError {
    pub fn text(&self) -> Text {
        match self {
            Self::ReadOnly => m::read_only(),
            Self::Missing => lm::problem_missing(),
            Self::NotAFile => lm::problem_not_a_file(),
            Self::Exists => m::exists(),
            Self::TooLarge(n) => {
                lm::problem_too_large(Text::data(format!("{:.1}", *n as f64 / (1024.0 * 1024.0))))
            }
            Self::Syntax(s) => m::syntax(s.text()),
            Self::UnusualForm(k) => lm::issue_unusual_form(Text::data(k.key().to_owned())),
            Self::Busy => m::busy(),
            Self::Io(e) => m::io(Text::data(e.clone())),
            Self::Rights(e) => m::rights(Text::data(e.clone())),
        }
    }
}

fn io_error(e: &std::io::Error) -> TeamWriteError {
    match e.kind() {
        std::io::ErrorKind::NotFound => TeamWriteError::Missing,
        std::io::ErrorKind::PermissionDenied => TeamWriteError::ReadOnly,
        _ => TeamWriteError::Io(e.to_string()),
    }
}

/// The file as it is now: its bytes, its text without BOM, whether it had one, and its permissions.
struct Current {
    raw: Vec<u8>,
    text: String,
    bom: bool,
    permissions: std::fs::Permissions,
}

fn read_current(path: &Path) -> Result<Current, TeamWriteError> {
    let meta = std::fs::metadata(path).map_err(|e| io_error(&e))?;
    if !meta.is_file() {
        return Err(TeamWriteError::NotAFile);
    }
    if meta.len() > MAX_TEAM_FILE_SIZE {
        return Err(TeamWriteError::TooLarge(meta.len()));
    }
    if meta.permissions().readonly() {
        return Err(TeamWriteError::ReadOnly);
    }
    let raw = std::fs::read(path).map_err(|e| io_error(&e))?;
    if raw.len() as u64 > MAX_TEAM_FILE_SIZE {
        return Err(TeamWriteError::TooLarge(raw.len() as u64));
    }
    let full = String::from_utf8(raw.clone()).map_err(|_| {
        TeamWriteError::Syntax(TeamSyntax {
            line: None,
            column: None,
            detail: "not UTF-8".into(),
        })
    })?;
    let text = strip_bom(&full).to_owned();
    let bom = text.len() != full.len();
    Ok(Current {
        raw,
        text,
        bom,
        permissions: meta.permissions(),
    })
}

fn name_of(t: &Table) -> &str {
    t.get("name")
        .and_then(Item::as_str)
        .unwrap_or_default()
        .trim()
}

/// Position of the first `[[kind]]` table named `name` (ignoring case).
fn position(doc: &DocumentMut, kind: TeamKind, name: &str) -> Option<usize> {
    doc.get(kind.key())?
        .as_array_of_tables()?
        .iter()
        .position(|t| name_of(t).eq_ignore_ascii_case(name.trim()))
}

/// The position of the table that comes first in the file (`None`: no table).
fn first_position(doc: &DocumentMut) -> Option<isize> {
    doc.iter()
        .flat_map(|(_, item)| match item {
            Item::ArrayOfTables(list) => list.iter().filter_map(Table::position).collect(),
            Item::Table(t) => t.position().into_iter().collect(),
            _ => Vec::new(),
        })
        .min()
}

/// The comment lines above table `i` of `[[key]]` when it is the first table of the file: the file's own head
/// comment, which must not go when that table is deleted.
fn head_comment(doc: &DocumentMut, key: &str, i: usize) -> Option<String> {
    let first = first_position(doc)?;
    let t = doc.get(key)?.as_array_of_tables()?.get(i)?;
    if t.position() != Some(first) {
        return None;
    }
    let prefix = t.decor().prefix()?.as_str()?;
    prefix
        .lines()
        .any(|l| l.trim_start().starts_with('#'))
        .then(|| prefix.to_owned())
}

/// Puts the head comment `head` above the table that is now first (or at the end of a file without tables).
fn put_head_comment(doc: &mut DocumentMut, head: &str) {
    let first = first_position(doc);
    for (_, item) in doc.iter_mut() {
        let tables: Vec<&mut Table> = match item {
            Item::ArrayOfTables(list) => list.iter_mut().collect(),
            Item::Table(t) => vec![t],
            _ => Vec::new(),
        };
        for t in tables {
            if first.is_some() && t.position() == first {
                let rest = t
                    .decor()
                    .prefix()
                    .and_then(|p| p.as_str())
                    .unwrap_or_default()
                    .trim_start_matches(['\r', '\n'])
                    .to_owned();
                let sep = if rest.is_empty() || head.ends_with("\n\n") {
                    ""
                } else {
                    "\n"
                };
                t.decor_mut().set_prefix(format!("{head}{sep}{rest}"));
                return;
            }
        }
    }
    let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
    doc.set_trailing(format!("{head}{trailing}"));
}

/// Whether the file has more than one `[[kind]]` table named `name`: then the table that is changed might not
/// be the one that was read (the reader skips a broken one), so such an entry is never changed or deleted.
fn ambiguous(doc: &DocumentMut, kind: TeamKind, name: &str) -> bool {
    doc.get(kind.key())
        .and_then(Item::as_array_of_tables)
        .is_some_and(|l| {
            l.iter()
                .filter(|t| name_of(t).eq_ignore_ascii_case(name.trim()))
                .count()
                > 1
        })
}

/// Writes `entry` into table `t`: its fields, never a stored password. Fields the entry does not have stay (a
/// newer version's fields, also a stored password someone wrote by hand, which is never read).
fn fill(t: &mut Table, entry: &TeamEntry) {
    let kept: Vec<(&str, Item)> = SECRET_KEYS
        .iter()
        .filter_map(|k| t.remove(k).map(|i| (*k, i)))
        .collect();
    match entry.without_secrets() {
        TeamEntry::Ssh(e) => fill_ssh(t, &e),
        TeamEntry::Rdp(e) => fill_rdp(t, &e),
    }
    for (k, i) in kept {
        t.insert(k, i);
    }
}

fn new_table(entry: &TeamEntry) -> Table {
    let mut t = Table::new();
    fill(&mut t, entry);
    t
}

/// Applies `changes` to the document read from the file (`file`: the same text parsed). New tables are returned
/// to be appended to the text.
fn apply(
    doc: &mut DocumentMut,
    file: &TeamFile,
    changes: &[TeamChange],
    report: &mut TeamWriteReport,
) -> Vec<(&'static str, Table)> {
    let mut appends: Vec<(&'static str, Table)> = Vec::new();
    let appended = |appends: &[(&str, Table)], kind: TeamKind, name: &str| {
        appends
            .iter()
            .any(|(k, t)| *k == kind.key() && name_of(t).eq_ignore_ascii_case(name.trim()))
    };
    for change in changes {
        let entry = change.entry();
        let kind = entry.kind();
        let key = kind.key();
        let taken = |doc: &DocumentMut, appends: &[(&str, Table)], name: &str| {
            position(doc, kind, name).is_some() || appended(appends, kind, name)
        };
        let refused = match change {
            TeamChange::Put(e) | TeamChange::Change { base: e, .. } | TeamChange::Remove(e)
                if ambiguous(doc, kind, e.name()) =>
            {
                Some(TeamRefusal::Ambiguous {
                    kind,
                    name: e.name().to_owned(),
                })
            }
            TeamChange::Add(e) => {
                if taken(doc, &appends, e.name()) {
                    Some(TeamRefusal::NameTaken {
                        kind,
                        name: e.name().to_owned(),
                    })
                } else {
                    appends.push((key, new_table(e)));
                    None
                }
            }
            TeamChange::Put(e) => {
                match position(doc, kind, e.name()).and_then(|i| table_mut(doc, kind, i)) {
                    Some(t) => {
                        t.clear();
                        fill(t, e);
                    }
                    None if appended(&appends, kind, e.name()) => {}
                    None => appends.push((key, new_table(e))),
                }
                None
            }
            TeamChange::Change { base, entry } => {
                let now = TeamEntry::find(file, kind, base.name());
                let renamed = !base.name().trim().eq_ignore_ascii_case(entry.name().trim());
                if now.as_ref() != Some(&base.without_secrets()) {
                    Some(TeamRefusal::Changed {
                        kind,
                        name: base.name().to_owned(),
                        now,
                    })
                } else if renamed && taken(doc, &appends, entry.name()) {
                    Some(TeamRefusal::NameTaken {
                        kind,
                        name: entry.name().to_owned(),
                    })
                } else {
                    match position(doc, kind, base.name()).and_then(|i| table_mut(doc, kind, i)) {
                        Some(t) => {
                            fill(t, entry);
                            None
                        }
                        None => Some(TeamRefusal::Changed {
                            kind,
                            name: base.name().to_owned(),
                            now: None,
                        }),
                    }
                }
            }
            TeamChange::Remove(base) => {
                let now = TeamEntry::find(file, kind, base.name());
                match position(doc, kind, base.name()) {
                    Some(i) if now.as_ref() == Some(&base.without_secrets()) => {
                        let head = head_comment(doc, key, i);
                        if let Some(list) = doc.get_mut(key).and_then(Item::as_array_of_tables_mut)
                        {
                            list.remove(i);
                            if list.is_empty() {
                                doc.remove(key);
                            }
                        }
                        if let Some(head) = head {
                            put_head_comment(doc, &head);
                        }
                        None
                    }
                    _ => Some(TeamRefusal::Changed {
                        kind,
                        name: base.name().to_owned(),
                        now,
                    }),
                }
            }
        };
        match refused {
            Some(r) => report.refused.push(r),
            None => report.done.push((kind, entry.name().to_owned())),
        }
    }
    appends
}

fn table_mut(doc: &mut DocumentMut, kind: TeamKind, i: usize) -> Option<&mut Table> {
    doc.get_mut(kind.key())?
        .as_array_of_tables_mut()?
        .get_mut(i)
}

/// Makes `changes` in the linked file at `path` (see the module documentation). Changes that are refused are in
/// the report; the others are written in one go. Nothing is written when nothing is to change.
pub fn write_team_file(
    path: &Path,
    changes: &[TeamChange],
) -> Result<TeamWriteReport, TeamWriteError> {
    for _ in 0..ATTEMPTS {
        let cur = read_current(path)?;
        let file = parse_team_file(&cur.text).map_err(TeamWriteError::Syntax)?;
        let mut doc: DocumentMut = cur.text.parse().map_err(|e: toml_edit::TomlError| {
            TeamWriteError::Syntax(TeamSyntax {
                line: None,
                column: None,
                detail: e.message().to_owned(),
            })
        })?;
        for kind in [TeamKind::Ssh, TeamKind::Rdp] {
            let used = changes.iter().any(|c| c.entry().kind() == kind);
            if used
                && doc
                    .get(kind.key())
                    .is_some_and(|i| i.as_array_of_tables().is_none())
            {
                return Err(TeamWriteError::UnusualForm(kind));
            }
        }
        let mut report = TeamWriteReport::default();
        let appends = apply(&mut doc, &file, changes, &mut report);
        if report.done.is_empty() {
            return Ok(report);
        }
        let base = same_eol(&cur.text, doc.to_string());
        let new = appends
            .into_iter()
            .fold(base, |text, (key, t)| append_array_table(&text, &[key], t));
        parse_team_file(&new).map_err(TeamWriteError::Syntax)?;
        let out = if cur.bom {
            format!("\u{feff}{new}")
        } else {
            new
        };
        if replace(path, &cur, &out)? {
            return Ok(report);
        }
    }
    Err(TeamWriteError::Busy)
}

/// A temporary file next to `path` that no other writer uses.
fn temp_path(path: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.{}-{nanos}.tmp", std::process::id()))
}

/// The file a write replaces: for a symbolic link the file it points to (the link itself stays a link).
fn target_of(path: &Path) -> Result<PathBuf, TeamWriteError> {
    let link = std::fs::symlink_metadata(path)
        .map_err(|e| io_error(&e))?
        .file_type()
        .is_symlink();
    if link {
        std::fs::canonicalize(path).map_err(|e| io_error(&e))
    } else {
        Ok(path.to_path_buf())
    }
}

/// Replaces the file with `text` if it is still what was read (`cur`); `false`: it changed meanwhile. The file
/// keeps who may read and write it: on Windows its access rights and attributes (`ReplaceFileW`), on Unix its
/// group and mode. When that is not possible, nothing is replaced and the problem is reported.
fn replace(path: &Path, cur: &Current, text: &str) -> Result<bool, TeamWriteError> {
    let target = target_of(path)?;
    let tmp = temp_path(&target);
    let fail = |e: TeamWriteError| {
        let _ = std::fs::remove_file(&tmp);
        e
    };
    std::fs::write(&tmp, text).map_err(|e| fail(io_error(&e)))?;
    #[cfg(unix)]
    keep_owner_rights(&target, &tmp, cur).map_err(fail)?;
    #[cfg(not(unix))]
    let _ = &cur.permissions;
    let still = std::fs::read(&target).map_err(|e| io_error(&e));
    if !matches!(&still, Ok(now) if *now == cur.raw) {
        let _ = std::fs::remove_file(&tmp);
        return still.map(|_| false);
    }
    swap(&target, &tmp).map_err(fail)?;
    Ok(true)
}

/// Gives the new file the group and mode of the file it replaces (the owner is the one who writes; a file of a
/// colleague stays usable for the group it belongs to).
#[cfg(unix)]
fn keep_owner_rights(target: &Path, tmp: &Path, cur: &Current) -> Result<(), TeamWriteError> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(target).map_err(|e| io_error(&e))?;
    let now = std::fs::metadata(tmp).map_err(|e| io_error(&e))?;
    if now.gid() != meta.gid() {
        std::os::unix::fs::lchown(tmp, None, Some(meta.gid()))
            .map_err(|e| TeamWriteError::Rights(e.to_string()))?;
    }
    std::fs::set_permissions(tmp, cur.permissions.clone())
        .map_err(|e| TeamWriteError::Rights(e.to_string()))?;
    let after = std::fs::metadata(tmp).map_err(|e| io_error(&e))?;
    if after.gid() != meta.gid() || after.mode() & 0o7777 != meta.mode() & 0o7777 {
        return Err(TeamWriteError::Rights(format!(
            "group {} mode {:o} instead of group {} mode {:o}",
            after.gid(),
            after.mode() & 0o7777,
            meta.gid(),
            meta.mode() & 0o7777
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn swap(target: &Path, tmp: &Path) -> Result<(), TeamWriteError> {
    std::fs::rename(tmp, target).map_err(|e| io_error(&e))
}

/// `ReplaceFileW` keeps the access rights (DACL), attributes, creation time and streams of the replaced file;
/// it fails instead of replacing when they cannot be carried over.
#[cfg(windows)]
fn swap(target: &Path, tmp: &Path) -> Result<(), TeamWriteError> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain(Some(0)).collect() };
    let (t, r) = (wide(target), wide(tmp));
    // SAFETY: both paths are NUL-terminated and live for the call; no backup file, no reserved pointers.
    let ok = unsafe {
        ReplaceFileW(
            t.as_ptr(),
            r.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok != 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    Err(match e.kind() {
        std::io::ErrorKind::PermissionDenied => TeamWriteError::ReadOnly,
        _ => TeamWriteError::Rights(e.to_string()),
    })
}

#[cfg(not(any(unix, windows)))]
fn swap(target: &Path, tmp: &Path) -> Result<(), TeamWriteError> {
    std::fs::rename(tmp, target).map_err(|e| io_error(&e))
}

/// Makes a new linked file at `path` with `entries` (without stored passwords). Refused when there is a file
/// already: it is never replaced.
pub fn create_team_file(path: &Path, entries: &[TeamEntry]) -> Result<(), TeamWriteError> {
    let mut text = String::new();
    push_comment(&mut text, &m::file_header());
    let mut seen: Vec<(TeamKind, String)> = Vec::new();
    for e in entries {
        let lower = e.name().trim().to_lowercase();
        if seen.iter().any(|(k, n)| *k == e.kind() && *n == lower) {
            continue;
        }
        seen.push((e.kind(), lower));
        text = append_array_table(&text, &[e.kind().key()], new_table(e));
    }
    parse_team_file(&text).map_err(TeamWriteError::Syntax)?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                TeamWriteError::Exists
            } else {
                io_error(&e)
            }
        })?;
    f.write_all(text.as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| io_error(&e))
}

#[cfg(test)]
#[path = "linked_write_tests.rs"]
mod tests;
