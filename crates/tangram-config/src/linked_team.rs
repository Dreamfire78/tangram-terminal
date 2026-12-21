//! The content of a linked connection file: the format of `connections.toml` (`[[ssh]]`, `[[rdp]]`),
//! read leniently because colleagues may run different versions: an unknown field or a broken entry is skipped
//! and reported, never the whole file. `[[wsl]]` is passed over (distributions are local). Stored passwords
//! (`password_secret`, `passphrase_secret`) are never taken from such a file.

use tangram_i18n::Text;
use tangram_i18n::t::linked as m;

use crate::own::{OwnRdp, OwnSsh, RdpKeyboardLayout};

/// The largest linked file that is read (a file with thousands of connections is far smaller).
pub const MAX_TEAM_FILE_SIZE: u64 = 4 * 1024 * 1024;

/// Fields of `[[ssh]]` (see [`OwnSsh`]); only used to drop unknown ones from an entry that does not parse as a
/// whole.
const SSH_KEYS: &[&str] = &[
    "name",
    "host",
    "user",
    "port",
    "identity_file",
    "proxy_jump",
    "shell",
    "init_script",
    "font_family",
    "font_size",
    "theme",
    "durable",
    "durable_orphan",
    "helper",
    "helper_update",
    "ignore_ssh_config",
    "tags",
    "group",
    "open_in_tab",
];

/// Fields of `[[rdp]]` (see [`OwnRdp`]), like [`SSH_KEYS`].
const RDP_KEYS: &[&str] = &[
    "name",
    "host",
    "port",
    "user",
    "domain",
    "keyboard_layout",
    "clipboard",
    "send_navigation_keys",
    "legacy_security",
    "send_user_name",
    "tags",
    "group",
    "open_in_tab",
];

/// Fields that name a stored password: never taken from a linked file.
const SECRET_KEYS: &[&str] = &["password_secret", "passphrase_secret"];

/// Kind of entry an issue is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamKind {
    /// An SSH connection.
    Ssh,
    /// An RDP connection.
    Rdp,
}

impl TeamKind {
    /// The kind written as `ssh` or `rdp`.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "ssh" => Some(Self::Ssh),
            "rdp" => Some(Self::Rdp),
            _ => None,
        }
    }

    /// `ssh` or `rdp`, as in the file and in a password binding.
    pub fn key(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Rdp => "rdp",
        }
    }
}

/// Something of a linked file that was skipped or ignored (the rest is used).
#[derive(Debug, Clone)]
pub enum TeamIssue {
    /// A top-level key other than `ssh`, `rdp`, `wsl`.
    UnknownSection(String),
    /// `ssh` or `rdp` is not a list of tables.
    UnusualForm(TeamKind),
    /// A field this version does not know (a colleague's newer version may have written it); the entry is used.
    UnknownField {
        /// Kind of the entry.
        kind: TeamKind,
        /// Name of the entry.
        entry: String,
        /// Name of the unknown field.
        field: String,
    },
    /// The entry without a name (1-based position among its kind).
    NoName {
        /// Kind of the entry.
        kind: TeamKind,
        /// 1-based position of the entry among those of its kind.
        index: usize,
    },
    /// A wrong value: the entry is skipped.
    BadEntry {
        /// Kind of the entry.
        kind: TeamKind,
        /// Name of the entry.
        entry: String,
        /// What is wrong with the value; a text that follows the language.
        detail: Text,
    },
    /// A second entry of the same kind and name (ignoring case): skipped.
    Duplicate {
        /// Kind of the entries.
        kind: TeamKind,
        /// The name both entries have.
        name: String,
    },
    /// `password_secret` / `passphrase_secret` were ignored.
    SecretIgnored {
        /// Kind of the entry.
        kind: TeamKind,
        /// Name of the entry.
        entry: String,
    },
}

impl TeamIssue {
    /// Whether an entry was left out because of it (a warning chip); other issues are notes only.
    pub fn skips_entry(&self) -> bool {
        matches!(
            self,
            Self::UnusualForm(_)
                | Self::NoName { .. }
                | Self::BadEntry { .. }
                | Self::Duplicate { .. }
        )
    }

    /// The explanation for the user.
    pub fn text(&self) -> Text {
        let d = |s: &str| Text::data(s.to_owned());
        match self {
            Self::UnknownSection(s) => m::issue_unknown_section(d(s)),
            Self::UnusualForm(k) => m::issue_unusual_form(d(k.key())),
            Self::UnknownField { kind, entry, field } => {
                m::issue_unknown_field(d(entry), d(field), d(kind.key()))
            }
            Self::NoName { kind, index } => m::issue_no_name(*index, d(kind.key())),
            Self::BadEntry {
                kind,
                entry,
                detail,
            } => m::issue_bad_entry(detail.clone(), d(entry), d(kind.key())),
            Self::Duplicate { kind, name } => m::issue_duplicate(d(kind.key()), d(name)),
            Self::SecretIgnored { kind, entry } => m::issue_secret_ignored(d(entry), d(kind.key())),
        }
    }
}

/// A syntax error that makes a linked file unreadable as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSyntax {
    /// Line of the error, counted from 1; `None` if the parser gave none.
    pub line: Option<usize>,
    /// Column of the error, counted from 1; `None` if the parser gave none.
    pub column: Option<usize>,
    /// English text of the parser (data).
    pub detail: String,
}

impl TeamSyntax {
    /// Explanation for the user, with the position if there is one.
    pub fn text(&self) -> Text {
        let detail = Text::data(self.detail.clone());
        match (self.line, self.column) {
            (Some(l), Some(c)) => m::syntax_at(c, detail, l),
            _ => m::syntax(detail),
        }
    }
}

/// What was taken from a linked file.
#[derive(Debug, Clone, Default)]
pub struct TeamFile {
    /// The SSH connections taken from the file.
    pub ssh: Vec<OwnSsh>,
    /// The RDP connections taken from the file.
    pub rdp: Vec<OwnRdp>,
    /// What was skipped or ignored.
    pub issues: Vec<TeamIssue>,
}

impl TeamFile {
    /// Number of connections.
    pub fn len(&self) -> usize {
        self.ssh.len() + self.rdp.len()
    }

    /// Whether the file has no connection.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of entries (or groups of entries) left out of the file because of a problem.
    pub fn skipped(&self) -> usize {
        self.issues.iter().filter(|i| i.skips_entry()).count()
    }

    /// The SSH entry `name` (ignoring case).
    pub fn find_ssh(&self, name: &str) -> Option<&OwnSsh> {
        self.ssh.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// The RDP entry `name` (ignoring case).
    pub fn find_rdp(&self, name: &str) -> Option<&OwnRdp> {
        self.rdp.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }
}

/// Parses the text of a linked file. Only a syntax error of the whole text is an error; everything else is
/// skipped entry by entry and reported in [`TeamFile::issues`].
pub fn parse_team_file(src: &str) -> Result<TeamFile, TeamSyntax> {
    let src = crate::settings::strip_bom(src);
    let table: toml::Table = toml::from_str(src).map_err(|e| {
        let (line, column) = e
            .span()
            .map(|s| crate::error::line_col(src, s.start))
            .map_or((None, None), |(l, c)| (Some(l), Some(c)));
        TeamSyntax {
            line,
            column,
            detail: e.message().to_owned(),
        }
    })?;
    let mut out = TeamFile::default();
    for (key, value) in table {
        match key.as_str() {
            "ssh" => {
                for (t, name) in entries(value, TeamKind::Ssh, &mut out.issues) {
                    match take::<OwnSsh>(t, &name, TeamKind::Ssh, SSH_KEYS, &mut out.issues) {
                        Some(e) if out.find_ssh(&e.name).is_some() => {
                            out.issues.push(TeamIssue::Duplicate {
                                kind: TeamKind::Ssh,
                                name,
                            });
                        }
                        Some(e) => out.ssh.push(e),
                        None => {}
                    }
                }
            }
            "rdp" => {
                for (t, name) in entries(value, TeamKind::Rdp, &mut out.issues) {
                    let Some(e) =
                        take::<OwnRdp>(t, &name, TeamKind::Rdp, RDP_KEYS, &mut out.issues)
                    else {
                        continue;
                    };
                    if let Some(layout) = &e.keyboard_layout
                        && let Err(detail) = RdpKeyboardLayout::parse(layout)
                    {
                        out.issues.push(TeamIssue::BadEntry {
                            kind: TeamKind::Rdp,
                            entry: name,
                            detail,
                        });
                    } else if out.find_rdp(&e.name).is_some() {
                        out.issues.push(TeamIssue::Duplicate {
                            kind: TeamKind::Rdp,
                            name,
                        });
                    } else {
                        out.rdp.push(e);
                    }
                }
            }
            // WSL distributions are local to each computer.
            "wsl" => {}
            other => out.issues.push(TeamIssue::UnknownSection(other.to_owned())),
        }
    }
    Ok(out)
}

/// The tables of list `value` with their (trimmed, non-empty) names; the others are reported.
fn entries(
    value: toml::Value,
    kind: TeamKind,
    issues: &mut Vec<TeamIssue>,
) -> Vec<(toml::Table, String)> {
    let toml::Value::Array(list) = value else {
        issues.push(TeamIssue::UnusualForm(kind));
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, v) in list.into_iter().enumerate() {
        let toml::Value::Table(mut t) = v else {
            issues.push(TeamIssue::UnusualForm(kind));
            continue;
        };
        let name = t
            .get("name")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        if name.is_empty() {
            issues.push(TeamIssue::NoName { kind, index: i + 1 });
            continue;
        }
        t.insert("name".into(), toml::Value::String(name.clone()));
        out.push((t, name));
    }
    out
}

/// One entry: stored passwords removed, then read as a whole; if that fails, fields this version does not know
/// are dropped (and reported) and it is read again. A wrong value skips the entry.
fn take<T: serde::de::DeserializeOwned>(
    mut t: toml::Table,
    name: &str,
    kind: TeamKind,
    known: &[&str],
    issues: &mut Vec<TeamIssue>,
) -> Option<T> {
    let mut had_secret = false;
    for k in SECRET_KEYS {
        had_secret |= t.remove(*k).is_some();
    }
    if had_secret {
        issues.push(TeamIssue::SecretIgnored {
            kind,
            entry: name.to_owned(),
        });
    }
    let first = toml::Value::Table(t.clone()).try_into::<T>();
    let err = match first {
        Ok(v) => return Some(v),
        Err(e) => e,
    };
    let unknown: Vec<String> = t
        .keys()
        .filter(|k| !known.contains(&k.as_str()))
        .cloned()
        .collect();
    if unknown.is_empty() {
        issues.push(TeamIssue::BadEntry {
            kind,
            entry: name.to_owned(),
            detail: Text::data(err.message().to_owned()),
        });
        return None;
    }
    for field in unknown {
        t.remove(&field);
        issues.push(TeamIssue::UnknownField {
            kind,
            entry: name.to_owned(),
            field,
        });
    }
    match toml::Value::Table(t).try_into::<T>() {
        Ok(v) => Some(v),
        Err(e) => {
            issues.push(TeamIssue::BadEntry {
                kind,
                entry: name.to_owned(),
                detail: Text::data(e.message().to_owned()),
            });
            None
        }
    }
}

/// The SSH entry of a linked file with the user's override `over` above it (only set fields count), named `id`.
/// The file has no stored passwords; those of the override are checked against their binding by the caller.
pub(crate) fn overlay_ssh(id: &str, team: &OwnSsh, over: Option<&OwnSsh>) -> OwnSsh {
    let Some(o) = over else {
        return OwnSsh {
            name: id.to_owned(),
            ..team.clone()
        };
    };
    let t = team.clone();
    OwnSsh {
        name: id.to_owned(),
        host: o.host.clone().or(t.host),
        user: o.user.clone().or(t.user),
        port: o.port.or(t.port),
        identity_file: o.identity_file.clone().or(t.identity_file),
        proxy_jump: o.proxy_jump.clone().or(t.proxy_jump),
        shell: o.shell.clone().or(t.shell),
        init_script: o.init_script.clone().or(t.init_script),
        font_family: o.font_family.clone().or(t.font_family),
        font_size: o.font_size.or(t.font_size),
        theme: o.theme.clone().or(t.theme),
        durable: o.durable.or(t.durable),
        durable_orphan: o.durable_orphan.or(t.durable_orphan),
        helper: o.helper.or(t.helper),
        helper_update: o.helper_update.or(t.helper_update),
        password_secret: o.password_secret.clone(),
        passphrase_secret: o.passphrase_secret.clone(),
        ignore_ssh_config: o.ignore_ssh_config || t.ignore_ssh_config,
        tags: if o.tags.is_empty() {
            t.tags
        } else {
            o.tags.clone()
        },
        group: o.group.clone().or(t.group),
        open_in_tab: o.open_in_tab.or(t.open_in_tab),
    }
}

/// The RDP entry of a linked file with the user's override `over` above it, named `id` (like [`overlay_ssh`]).
pub(crate) fn overlay_rdp(id: &str, team: &OwnRdp, over: Option<&OwnRdp>) -> OwnRdp {
    let Some(o) = over else {
        return OwnRdp {
            name: id.to_owned(),
            ..team.clone()
        };
    };
    let t = team.clone();
    OwnRdp {
        name: id.to_owned(),
        host: o.host.clone().or(t.host),
        port: o.port.or(t.port),
        user: o.user.clone().or(t.user),
        domain: o.domain.clone().or(t.domain),
        password_secret: o.password_secret.clone(),
        keyboard_layout: o.keyboard_layout.clone().or(t.keyboard_layout),
        clipboard: o.clipboard.or(t.clipboard),
        send_navigation_keys: o.send_navigation_keys.or(t.send_navigation_keys),
        legacy_security: o.legacy_security.or(t.legacy_security),
        send_user_name: o.send_user_name.or(t.send_user_name),
        tags: if o.tags.is_empty() {
            t.tags
        } else {
            o.tags.clone()
        },
        group: o.group.clone().or(t.group),
        open_in_tab: o.open_in_tab.or(t.open_in_tab),
    }
}
