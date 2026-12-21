//! The list of connections and the resolution of an SSH host to concrete parameters.
//!
//! [`Connections`] combines the hosts of `~/.ssh/config` and the own entries of
//! `connections.toml`. [`Connections::resolve_ssh`] turns an alias or a typed
//! `user@host[:port]` into a [`ResolvedHost`] the way OpenSSH would (first value wins), with own
//! entries overriding the fields they set. Nothing here touches the network or runs programs.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tangram_i18n::t::config_issue as m;
use tangram_i18n::{Lang, Text};

use crate::error::ConfigIssue;
use crate::linked::LinkedFiles;
use crate::linked_set::LinkedSet;
use crate::mobaxterm::{self, ExistingTarget, ImportEntry, MxKind};
use crate::own::{OwnConnections, OwnRdp, OwnSsh};
use crate::paths::{PathMode, Paths};
use crate::putty::{ForeignSession, ForeignSessions, ForeignSource};
use crate::shell::ShellProfile;
use crate::ssh_config::{Lookup, SshConfig, SshLocations, expand_tilde};
use crate::wsl::WslDistribution;

/// Maximum number of chained `ProxyJump` hops (also protects against loops).
const MAX_JUMP_DEPTH: usize = 8;
const DEFAULT_PORT: u16 = 22;
const DEFAULT_ALIVE_COUNT: u32 = 3;
const DEFAULT_AUTH: &[&str] = &["publickey", "keyboard-interactive", "password"];

/// Where a connection comes from (shown as a chip in the connection manager).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionSource {
    /// Host of `~/.ssh/config`, unchanged.
    SshConfig,
    /// Only in `connections.toml`.
    Own,
    /// Host of `~/.ssh/config` with fields overridden in `connections.toml`.
    SshConfigWithOverrides,
    /// Installed WSL distribution.
    Wsl,
    /// Local shell profile.
    Local,
    /// Session of PuTTY (only read).
    Putty,
    /// Session of SuperPuTTY (only read).
    SuperPutty,
    /// Connection of a linked connection file (shared in a team; [`ConnectionEntry::file`] names the file),
    /// perhaps with overrides in `connections.toml`.
    Linked,
}

impl ConnectionSource {
    /// A session of PuTTY or SuperPuTTY: shown and connected, but never changed here.
    pub fn is_foreign(self) -> bool {
        matches!(self, Self::Putty | Self::SuperPutty)
    }
}

/// What kind of session a list entry opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    /// A local shell profile.
    Local,
    /// A WSL distribution.
    Wsl,
    /// An SSH connection.
    Ssh,
    /// Stored only; not usable before M7.
    Rdp,
}

/// One line of the connection list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionEntry {
    /// Identifier to pass on: shell profile id, distribution name, SSH alias or RDP name.
    pub id: String,
    /// Name to show.
    pub name: String,
    /// Where the entry is stored or comes from.
    pub source: ConnectionSource,
    /// What opening it starts.
    pub kind: ConnectionKind,
    /// Tags (no spaces, no `#`); empty: none.
    pub tags: Vec<String>,
    /// The linked connection file of a [`ConnectionSource::Linked`] connection.
    pub file: Option<LinkedRef>,
}

/// The linked connection file a connection comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRef {
    /// Fixed id of the file (part of the connection's id).
    pub id: String,
    /// Name of the file's block.
    pub name: String,
}

/// Why an input could not be resolved. The UI shows [`ResolveError::text`]; `Display` is English (logs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The input is empty.
    Empty,
    /// The port is not a valid port number; the text is what was typed.
    InvalidPort(String),
    /// The chain of jump hosts is longer than allowed (or loops).
    ProxyChainTooDeep,
    /// A session of PuTTY or SuperPuTTY (`putty:…`) that is not there (any more, or not read yet).
    UnknownSession(String),
    /// A connection of a linked connection file (`team:…`) that is not there (any more, or not read yet).
    UnknownLinked(String),
}

impl ResolveError {
    /// The explanation for the user.
    pub fn text(&self) -> Text {
        match self {
            Self::Empty => m::resolve_empty(),
            Self::InvalidPort(p) => m::resolve_invalid_port(p),
            Self::ProxyChainTooDeep => m::resolve_proxy_loop(),
            Self::UnknownSession(id) => tangram_i18n::t::putty::resolve_unknown(Text::data(
                crate::putty::display_name(id).to_owned(),
            )),
            Self::UnknownLinked(id) => tangram_i18n::t::linked::resolve_unknown(Text::data(
                crate::linked::linked_display_name(id).to_owned(),
            )),
        }
    }
}

/// English, for log files; the UI uses [`ResolveError::text`].
impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().resolve_in(Lang::En))
    }
}

impl std::error::Error for ResolveError {}

/// A hand-typed target `[ssh://][user@]host[:port]` (`[v6]:port` for IPv6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// User name; `None` if none was typed.
    pub user: Option<String>,
    /// Host name or address.
    pub host: String,
    /// TCP port; `None` if none was typed.
    pub port: Option<u16>,
}

/// Parses `user@host`, `host:port`, `user@host:port`, `user@[::1]:22`, `ssh://user@host`.
pub fn parse_target(input: &str) -> Result<Target, ResolveError> {
    let s = input.trim();
    let s = s.strip_prefix("ssh://").unwrap_or(s);
    let (user, rest) = match s.rfind('@') {
        Some(i) => (
            Some(s[..i].to_string()).filter(|u| !u.is_empty()),
            &s[i + 1..],
        ),
        None => (None, s),
    };
    let port = |p: &str| -> Result<u16, ResolveError> {
        p.parse::<u16>()
            .ok()
            .filter(|n| *n != 0)
            .ok_or_else(|| ResolveError::InvalidPort(p.to_string()))
    };
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (h, after) = inner.split_once(']').ok_or(ResolveError::Empty)?;
        match after.strip_prefix(':') {
            Some(p) => (h, Some(port(p)?)),
            None if after.is_empty() => (h, None),
            None => return Err(ResolveError::Empty),
        }
    } else if rest.matches(':').count() == 1 {
        let (h, p) = rest.split_once(':').unwrap_or((rest, ""));
        (h, Some(port(p)?))
    } else {
        (rest, None)
    };
    if host.is_empty() {
        return Err(ResolveError::Empty);
    }
    Ok(Target {
        user,
        host: host.to_string(),
        port,
    })
}

/// A hand-typed RDP target `rdp://[[DOMAIN\]user@]host[:port]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpTarget {
    /// Windows domain; `None` if none was typed.
    pub domain: Option<String>,
    /// User name; `None` if none was typed.
    pub user: Option<String>,
    /// Host name or address.
    pub host: String,
    /// `None`: the default port (3389).
    pub port: Option<u16>,
}

/// Parses `rdp://host`, `rdp://user@host:port`, `rdp://DOMAIN\user@[::1]:3390` (the scheme in any case). Anything
/// else (no scheme, empty host or user, bad port, blanks, a second scheme or a path) is an error.
pub fn parse_rdp_target(input: &str) -> Result<RdpTarget, ResolveError> {
    let s = input.trim();
    let rest = match s.get(..6) {
        Some(p) if p.eq_ignore_ascii_case("rdp://") => &s[6..],
        _ => return Err(ResolveError::Empty),
    };
    if rest.contains(char::is_whitespace) || rest.contains('/') {
        return Err(ResolveError::Empty);
    }
    // The login is everything before the last '@' (a user may be `name@corp.example`).
    let (login, host_part) = match rest.rfind('@') {
        Some(i) => (Some(&rest[..i]), &rest[i + 1..]),
        None => (None, rest),
    };
    if host_part.contains('\\') || login.is_some_and(str::is_empty) {
        return Err(ResolveError::Empty);
    }
    let (domain, user) = match login {
        None => (None, None),
        Some(l) => match l.split_once('\\') {
            Some((d, u)) if !d.is_empty() && !u.is_empty() && !u.contains('\\') => {
                (Some(d.to_owned()), Some(u.to_owned()))
            }
            Some(_) => return Err(ResolveError::Empty),
            None => (None, Some(l.to_owned())),
        },
    };
    let t = parse_target(host_part)?;
    Ok(RdpTarget {
        domain,
        user,
        host: t.host,
        port: t.port,
    })
}

/// `StrictHostKeyChecking`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StrictHostKeyChecking {
    /// Ask for unknown hosts (default).
    #[default]
    Ask,
    /// Refuse unknown hosts.
    Yes,
    /// Accept unknown hosts without asking (`no` / `off`).
    No,
    /// Accept new hosts, refuse changed keys.
    AcceptNew,
}

/// Per-connection settings only the app cares about (from `connections.toml`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostAppSettings {
    /// Command run after signing in instead of the login shell; not set = the login shell.
    pub shell: Option<String>,
    /// Commands to run after login.
    pub init_script: Option<String>,
    /// Font of the terminal; not set = as in the settings.
    pub font_family: Option<String>,
    /// Font size of the terminal; not set = as in the settings.
    pub font_size: Option<f64>,
    /// Name of the colour scheme; not set = as in the settings.
    pub theme: Option<String>,
    /// Durable sessions: not set = ask for every new shell, `true` = always durable, `false` = always normal.
    pub durable: Option<bool>,
    /// How long a detached durable session lives on the target; not set = as in the settings.
    pub durable_orphan: Option<crate::own::DurableOrphan>,
    /// Remote helper: `true` = the user agreed to install and update it, `false` = never for this host, not set = ask when connecting.
    pub helper: Option<bool>,
    /// Whether a different helper version is replaced automatically or only after asking; not set = as in the settings.
    pub helper_update: Option<crate::own::HelperUpdate>,
    /// Name of the stored secret with the login password.
    pub password_secret: Option<String>,
    /// Name of the stored secret with the key passphrase.
    pub passphrase_secret: Option<String>,
    /// A connection of a linked file whose override names a stored password, but the file points the connection
    /// to another target than the one the password was stored for (or the binding is missing): the password is
    /// not used (`password_secret` is `None`) and asked for instead.
    pub password_target_changed: bool,
}

/// Where a key file comes from when the user did not enter it himself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrigin {
    /// A linked connection file (team file) and no override of the user names a key file.
    TeamFile,
    /// An import (MobaXterm, PuTTY, SuperPuTTY), or a session of PuTTY or SuperPuTTY read as it is.
    Import,
}

/// A key file of [`ResolvedHost::identity_files`] the user did not enter himself: on another computer it is only
/// opened after a question (`tangram-ssh`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignKeyFile {
    /// Path of the key file.
    pub path: PathBuf,
    /// Why the key file is treated with care.
    pub origin: KeyOrigin,
}

/// All parameters for connecting to one host. The field names match `HostParams` of `tangram-ssh`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedHost {
    /// What the user selected or typed (alias or `user@host:port`).
    pub alias: String,
    /// Host name or address to connect to.
    pub hostname: String,
    /// TCP port.
    pub port: u16,
    /// Login user.
    pub user: String,
    /// `IdentityFile`s in order, `~` and `%`-tokens expanded. Empty = OpenSSH defaults
    /// (`~/.ssh/id_ed25519`, ...) are up to the connecting side.
    pub identity_files: Vec<PathBuf>,
    /// The entries of `identity_files` that come from a team file or an import (see [`ForeignKeyFile`]).
    pub foreign_identity_files: Vec<ForeignKeyFile>,
    /// Use only the key files listed (`IdentitiesOnly`), not those of the agent.
    pub identities_only: bool,
    /// `IdentityAgent`: socket or pipe of the agent; `None` = not set.
    pub identity_agent: Option<String>,
    /// Jump hosts in connection order (first = first hop), each fully resolved.
    pub proxy_jump: Vec<ResolvedHost>,
    /// Authentication methods in order of preference.
    pub preferred_auth: Vec<String>,
    /// `PubkeyAuthentication`.
    pub pubkey_auth: bool,
    /// `PasswordAuthentication`.
    pub password_auth: bool,
    /// `KbdInteractiveAuthentication`.
    pub kbd_interactive_auth: bool,
    /// `ServerAliveInterval`; `None` = not set (caller applies its default), `Some(0)` = off
    /// (like OpenSSH).
    pub keepalive_interval: Option<Duration>,
    /// `ServerAliveCountMax`: unanswered keepalives before the connection is dropped.
    pub keepalive_count_max: u32,
    /// `ConnectTimeout`; `None` = not set.
    pub connect_timeout: Option<Duration>,
    /// `UserKnownHostsFile`: read, and new keys are appended to the first one. In portable mode
    /// (nothing configured) only the program's own file in the data folder.
    pub user_known_hosts_files: Vec<PathBuf>,
    /// Known host files that are only read, never changed: in portable mode (nothing
    /// configured) the shared `~/.ssh/known_hosts` and `known_hosts2`, so hosts known there are
    /// not asked for again. Empty otherwise.
    pub read_only_known_hosts_files: Vec<PathBuf>,
    /// How unknown host keys are treated.
    pub strict_host_key_checking: StrictHostKeyChecking,
    /// `AddKeysToAgent` (only remembered).
    pub add_keys_to_agent: Option<String>,
    /// Where the connection is stored or comes from.
    pub source: ConnectionSource,
    /// Settings that only the program itself uses.
    pub app: HostAppSettings,
}

/// The connection data of both sources.
#[derive(Debug, Clone, Default)]
pub struct Connections {
    /// The hosts of `~/.ssh/config`.
    pub ssh_config: SshConfig,
    /// The entries of `connections.toml`.
    pub own: OwnConnections,
    /// Where the `ssh_config` files and the home folder are.
    pub locations: Option<SshLocations>,
    /// The program's own known_hosts file (portable mode): new host keys go there instead of
    /// `~/.ssh/known_hosts`, which is then only read. `None`: the OpenSSH default.
    pub own_known_hosts: Option<PathBuf>,
    /// Problems to show to the user: skipped `Match` blocks, invalid `connections.toml`.
    pub warnings: Vec<ConfigIssue>,
    /// Sessions of PuTTY and SuperPuTTY (read by the app on a thread of its own, see [`Connections::set_foreign`]).
    pub foreign: ForeignList,
    /// Linked connection files and what was read of them (read by the app on threads of their own, see
    /// [`Connections::set_linked_data`]).
    pub linked: LinkedSet,
    /// `key_paths.toml`: which key files of own entries were written by an import.
    pub key_paths: crate::key_paths::KeyPaths,
}

/// The sessions of PuTTY and SuperPuTTY of [`Connections`] and which of them are listed.
#[derive(Debug, Clone, Default)]
pub struct ForeignList {
    sessions: Arc<ForeignSessions>,
    /// Ids of the sessions that are not listed: same target as a connection before them, or not an SSH session
    /// with a usable host.
    hidden: HashSet<String>,
}

impl ForeignList {
    /// Everything that was read.
    pub fn sessions(&self) -> &Arc<ForeignSessions> {
        &self.sessions
    }
}

/// An own entry that only holds answers for a session of PuTTY or SuperPuTTY: named by the session's id, without
/// a host (written by [`crate::set_ssh_helper`] or [`crate::set_ssh_durable`]). It is not a connection of its own.
pub fn is_foreign_stub(e: &OwnSsh) -> bool {
    e.host.is_none() && crate::putty::is_foreign_id(&e.name)
}

/// An own entry that is a connection of its own: not the answers for a session of PuTTY or SuperPuTTY and not the
/// overrides of a connection of a linked file (`team:<file>/<name>`).
pub fn is_own_connection(e: &OwnSsh) -> bool {
    !is_foreign_stub(e) && !crate::linked::is_linked_id(&e.name)
}

/// The values of a session (`session`) with the answers of its own entry `stub` above them.
fn over_session(stub: Option<&OwnSsh>, session: OwnSsh) -> OwnSsh {
    let Some(s) = stub else {
        return session;
    };
    OwnSsh {
        name: session.name,
        host: session.host,
        user: s.user.clone().or(session.user),
        port: s.port.or(session.port),
        identity_file: s.identity_file.clone().or(session.identity_file),
        tags: if s.tags.is_empty() {
            session.tags
        } else {
            s.tags.clone()
        },
        ..s.clone()
    }
}

impl Connections {
    /// Reads `connections.toml` and the `ssh_config` files. An invalid `connections.toml` gives
    /// a warning and no own entries (the rest keeps working).
    pub fn load(paths: &Paths, loc: &SshLocations) -> Self {
        let mut warnings = Vec::new();
        let ssh_config = SshConfig::load(loc);
        warnings.extend(ssh_config.warnings.iter().cloned());
        let own = OwnConnections::load(&paths.connections_file()).unwrap_or_else(|e| {
            warnings.push(e);
            OwnConnections::default()
        });
        let linked = match LinkedFiles::load(paths) {
            Ok((files, w)) => {
                warnings.extend(w);
                files
            }
            Err(e) => {
                warnings.push(e);
                LinkedFiles::default()
            }
        };
        Self {
            ssh_config,
            own,
            locations: Some(loc.clone()),
            own_known_hosts: Self::own_known_hosts_for(paths),
            warnings,
            linked: LinkedSet::new(linked, &paths.config_dir, Some(&loc.home)),
            key_paths: crate::key_paths::KeyPaths::load(paths),
            ..Self::default()
        }
    }

    /// Nothing loaded (no files).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Nothing loaded, but with the known_hosts file that belongs to `paths` (portable mode).
    pub fn empty_for(paths: &Paths) -> Self {
        Self {
            own_known_hosts: Self::own_known_hosts_for(paths),
            ..Self::default()
        }
    }

    /// The program's own known_hosts file: only in portable mode, where nothing may be left in
    /// the user's profile on a foreign computer.
    fn own_known_hosts_for(paths: &Paths) -> Option<PathBuf> {
        (paths.mode == PathMode::Portable).then(|| paths.ssh_known_hosts_file())
    }

    /// Files and folders to watch for changes (`connections.toml` itself is added by the caller).
    pub fn watch_paths(&self) -> Vec<PathBuf> {
        let mut v = self.ssh_config.files.clone();
        v.extend(self.ssh_config.dirs.iter().cloned());
        v
    }

    /// The connections that exist: own SSH and RDP entries and the hosts of `~/.ssh/config` (as they resolve).
    /// The import and the list of PuTTY sessions compare with them.
    pub fn existing_targets(&self) -> Vec<ExistingTarget> {
        let mut out = Vec::new();
        for e in self.own.ssh.iter().filter(|e| is_own_connection(e)) {
            out.push(ExistingTarget {
                name: e.name.clone(),
                rdp: false,
                host: e.host.clone().unwrap_or_else(|| e.name.clone()),
                port: e.port.unwrap_or(DEFAULT_PORT),
                user: e.user.clone(),
            });
        }
        for alias in self.ssh_config.host_aliases() {
            if let Ok(h) = self.resolve_ssh(&alias) {
                out.push(ExistingTarget {
                    name: alias,
                    rdp: false,
                    host: h.hostname,
                    port: h.port,
                    user: Some(h.user),
                });
            }
        }
        for r in self.own_rdp() {
            out.push(ExistingTarget {
                name: r.name.clone(),
                rdp: true,
                host: r.host.clone().unwrap_or_else(|| r.name.clone()),
                port: r.port_or_default(),
                user: r.user.clone(),
            });
        }
        out
    }

    /// Takes the sessions of PuTTY and SuperPuTTY (call it again after every reload of the configuration). Listed
    /// are the SSH sessions with a usable host whose target no connection before them has: own entries and
    /// `~/.ssh/config` before PuTTY before SuperPuTTY. Hidden sessions still resolve by their id.
    pub fn set_foreign(&mut self, foreign: Arc<ForeignSessions>) {
        let mut existing = if foreign.is_empty() {
            Vec::new()
        } else {
            self.existing_targets()
        };
        let mut hidden = HashSet::new();
        for f in foreign.all() {
            let entry = (f.session.kind == Some(MxKind::Ssh))
                .then(|| mobaxterm::session_entry(&f.session))
                .flatten();
            let Some(entry) = entry else {
                hidden.insert(f.id.clone());
                continue;
            };
            if existing.iter().any(|e| mobaxterm::same_target(&entry, e)) {
                hidden.insert(f.id.clone());
                continue;
            }
            if let ImportEntry::Ssh(e) = &entry {
                existing.push(ExistingTarget {
                    name: f.id.clone(),
                    rdp: false,
                    host: e.host.clone().unwrap_or_default(),
                    port: e.port.unwrap_or(DEFAULT_PORT),
                    user: e.user.clone(),
                });
            }
        }
        self.foreign = ForeignList {
            sessions: foreign,
            hidden,
        };
    }

    /// The sessions of PuTTY and SuperPuTTY that are listed.
    pub fn foreign_listed(&self) -> impl Iterator<Item = &ForeignSession> {
        self.foreign
            .sessions
            .all()
            .filter(|f| !self.foreign.hidden.contains(&f.id))
    }

    /// What connecting to `id` leaves out of a session of PuTTY or SuperPuTTY (proxy, port forwardings, command
    /// after signing in), as lines to show; empty when `id` connects to no such session (also when an own entry or
    /// a host of `~/.ssh/config` has that name).
    pub fn foreign_unused(&self, id: &str) -> Vec<tangram_i18n::Text> {
        let id = id.trim();
        if !crate::putty::is_foreign_id(id)
            || self.own.find_ssh(id).is_some_and(|e| !is_foreign_stub(e))
            || self.ssh_config.has_alias(id)
        {
            return Vec::new();
        }
        let Some(f) = self.foreign.sessions.find(id) else {
            return Vec::new();
        };
        f.unused().into_iter().map(|u| u.text(f.source)).collect()
    }

    /// An own SSH entry with the values of session `id` of PuTTY or SuperPuTTY (name: the session's name).
    pub fn foreign_as_own(&self, id: &str) -> Option<OwnSsh> {
        let f = self.foreign.sessions.find(id)?;
        let s = &f.session;
        let host = s.host.trim();
        if f.session.kind != Some(MxKind::Ssh) || host.is_empty() {
            return None;
        }
        let port = s
            .port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0 && *p != DEFAULT_PORT);
        let opt = |v: &str| Some(v.trim().to_owned()).filter(|v| !v.is_empty());
        Some(OwnSsh {
            name: f.name().to_owned(),
            host: Some(host.to_owned()),
            port,
            user: opt(&s.user),
            identity_file: opt(&s.key),
            tags: f.tags(),
            ..OwnSsh::default()
        })
    }

    /// SSH and RDP entries: `ssh_config` hosts first (file order), then own entries, then the listed sessions of
    /// PuTTY and SuperPuTTY.
    pub fn entries(&self) -> Vec<ConnectionEntry> {
        let mut out = Vec::new();
        let aliases = self.ssh_config.host_aliases();
        for a in &aliases {
            let overridden = self.own.find_ssh(a).is_some();
            out.push(ConnectionEntry {
                id: a.clone(),
                name: a.clone(),
                source: if overridden {
                    ConnectionSource::SshConfigWithOverrides
                } else {
                    ConnectionSource::SshConfig
                },
                kind: ConnectionKind::Ssh,
                tags: self
                    .own
                    .find_ssh(a)
                    .map(|o| o.tags.clone())
                    .unwrap_or_default(),
                file: None,
            });
        }
        for e in &self.own.ssh {
            if !is_own_connection(e) || aliases.iter().any(|a| a.eq_ignore_ascii_case(&e.name)) {
                continue;
            }
            out.push(ConnectionEntry {
                id: e.name.clone(),
                name: e.name.clone(),
                source: ConnectionSource::Own,
                kind: ConnectionKind::Ssh,
                tags: e.tags.clone(),
                file: None,
            });
        }
        for r in self.own_rdp() {
            out.push(ConnectionEntry {
                id: r.name.clone(),
                name: r.name.clone(),
                source: ConnectionSource::Own,
                kind: ConnectionKind::Rdp,
                tags: r.tags.clone(),
                file: None,
            });
        }
        for f in self.foreign_listed() {
            out.push(ConnectionEntry {
                id: f.id.clone(),
                name: f.name().to_owned(),
                source: match f.source {
                    ForeignSource::Putty => ConnectionSource::Putty,
                    ForeignSource::SuperPutty => ConnectionSource::SuperPutty,
                },
                kind: ConnectionKind::Ssh,
                tags: f.tags(),
                file: None,
            });
        }
        out.extend(self.linked_entries());
        out
    }

    /// The tags of WSL distribution `name` (case-insensitive); empty: none.
    pub fn wsl_tags(&self, name: &str) -> Vec<String> {
        self.own
            .wsl
            .iter()
            .find(|w| w.name.eq_ignore_ascii_case(name))
            .map(|w| w.tags.clone())
            .unwrap_or_default()
    }

    /// `open_in_tab` of SSH connection `name` (case-insensitive; also a deviation of a host of `~/.ssh/config`).
    pub fn ssh_open_in_tab(&self, name: &str) -> Option<crate::own::OpenInTab> {
        if crate::linked::is_linked_id(name) {
            return self.linked_ssh(name).and_then(|e| e.open_in_tab);
        }
        self.own.find_ssh(name).and_then(|e| e.open_in_tab)
    }

    /// `open_in_tab` of RDP connection `name` (case-insensitive).
    pub fn rdp_open_in_tab(&self, name: &str) -> Option<crate::own::OpenInTab> {
        self.find_rdp(name).and_then(|e| e.open_in_tab)
    }

    /// `open_in_tab` of WSL distribution `name` (case-insensitive).
    pub fn wsl_open_in_tab(&self, name: &str) -> Option<crate::own::OpenInTab> {
        self.own
            .wsl
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
            .and_then(|e| e.open_in_tab)
    }

    /// The RDP connections: the own entries (without overrides of connections of linked files), then those of the
    /// linked files with the overrides applied (named by their id, `team:<file>/<name>`).
    pub fn rdp(&self) -> Vec<OwnRdp> {
        let mut out: Vec<OwnRdp> = self.own_rdp().cloned().collect();
        out.extend(self.linked_rdp());
        out
    }

    /// Whether there is any RDP connection.
    pub fn has_rdp(&self) -> bool {
        self.own_rdp().next().is_some() || self.linked.has_rdp()
    }

    /// The own RDP entries that are connections (not overrides of a connection of a linked file).
    pub fn own_rdp(&self) -> impl Iterator<Item = &OwnRdp> {
        self.own
            .rdp
            .iter()
            .filter(|r| !crate::linked::is_linked_id(&r.name))
    }

    /// The RDP connection `name` (ignoring case): an own entry, or one of a linked file with its overrides.
    pub fn find_rdp(&self, name: &str) -> Option<OwnRdp> {
        if crate::linked::is_linked_id(name) {
            return self.linked_rdp_entry(name);
        }
        self.own_rdp()
            .find(|e| e.name.eq_ignore_ascii_case(name))
            .cloned()
    }

    /// Resolves an alias (from `~/.ssh/config` or `connections.toml`) or a typed
    /// `user@host[:port]`.
    pub fn resolve_ssh(&self, input: &str) -> Result<ResolvedHost, ResolveError> {
        self.resolve_depth(input, 0)
    }

    pub(crate) fn resolve_depth(
        &self,
        input: &str,
        depth: usize,
    ) -> Result<ResolvedHost, ResolveError> {
        if depth > MAX_JUMP_DEPTH {
            return Err(ResolveError::ProxyChainTooDeep);
        }
        let input = input.trim();
        if input.is_empty() {
            return Err(ResolveError::Empty);
        }
        let loc = self.locations.clone().unwrap_or_else(SshLocations::none);
        let found = self.own.find_ssh(input);
        let in_ssh_config = self.ssh_config.has_alias(input);
        // An own entry without a host named like a session only holds answers given for that session (helper,
        // durable sessions); the session supplies the target.
        let stub = found.filter(|e| is_foreign_stub(e));
        let own_entry = found.filter(|e| is_own_connection(e));
        // A connection of a linked file: its entry with the user's overrides above it (only by its id).
        let linked_file = crate::linked::split_linked_id(input).map(|(file, _)| file);
        let linked = match linked_file {
            Some(_) => Some(
                self.linked_ssh(input)
                    .ok_or_else(|| ResolveError::UnknownLinked(input.to_owned()))?,
            ),
            None => None,
        };
        // A session of PuTTY or SuperPuTTY: like an own entry with its values (a name of `connections.toml` or
        // `~/.ssh/config` comes first).
        let foreign = if own_entry.is_none() && !in_ssh_config && crate::putty::is_foreign_id(input)
        {
            match (
                self.foreign_as_own(input),
                self.foreign.sessions.find(input),
            ) {
                (Some(o), Some(f)) => Some((over_session(stub, o), f.source)),
                _ => return Err(ResolveError::UnknownSession(input.to_owned())),
            }
        } else {
            None
        };
        let own = own_entry
            .or(foreign.as_ref().map(|(o, _)| o))
            .or(linked.as_ref());

        let (typed_user, typed_port, host_key) = if own.is_some() || in_ssh_config {
            // An own entry written like `user@host:port` (remembered) matches on its host.
            let key = match own {
                Some(o) if input.contains(['@', ':']) => {
                    o.host.clone().unwrap_or_else(|| input.to_string())
                }
                _ => input.to_string(),
            };
            (None, None, key)
        } else {
            let t = parse_target(input)?;
            (t.user, t.port, t.host)
        };

        let empty = OwnSsh::default();
        let o = own.unwrap_or(&empty);
        // An own entry whose host is a `Host` of `~/.ssh/config` (also a pattern) connects like
        // `ssh <host>`: that host's options apply (HostName, Port, User, IdentityFile, …), the
        // fields of the own entry still win. Not for a deviation of an alias of `~/.ssh/config`,
        // where `host` replaces `HostName`.
        let via_alias = match own {
            Some(o) if !in_ssh_config && !o.ignore_ssh_config => o
                .host
                .as_deref()
                .map(str::trim)
                .filter(|h| !h.is_empty() && self.ssh_config.host_matches(h))
                .map(str::to_owned),
            _ => None,
        };
        let host_key = via_alias.clone().unwrap_or(host_key);
        let lookup = if o.ignore_ssh_config {
            Lookup::default()
        } else {
            self.ssh_config.lookup(&host_key)
        };

        let local_user = loc.local_user.clone();
        let home = &loc.home;
        let tokens = |hostname: &str, port: u16, user: &str| Tokens {
            h: hostname.to_string(),
            p: port.to_string(),
            r: user.to_string(),
            u: local_user.clone(),
            d: home.to_string_lossy().into_owned(),
            n: host_key.clone(),
        };

        let first_port = lookup
            .first_value("port")
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p != 0);
        let port = typed_port.or(o.port).or(first_port).unwrap_or(DEFAULT_PORT);
        let user = typed_user
            .or_else(|| o.user.clone())
            .or_else(|| lookup.first_value("user").map(str::to_string))
            .unwrap_or_else(|| local_user.clone());
        // Through an alias, `host` names the alias, not the machine.
        let own_hostname = if via_alias.is_some() {
            None
        } else {
            o.host.clone()
        };
        let hostname = own_hostname
            .or_else(|| {
                lookup
                    .first_value("hostname")
                    .map(|h| tokens(&host_key, port, &user).expand(h))
            })
            .unwrap_or_else(|| host_key.clone());
        let tk = tokens(&hostname, port, &user);

        let identity_files = identity_files(o, &lookup, &tk, home);
        // Who wrote the key file of the entry: a team file (unless the user's override names one), an import, or
        // the user.
        let key_origin = if linked.is_some() {
            self.own
                .find_ssh(input)
                .is_none_or(|over| over.identity_file.is_none())
                .then_some(KeyOrigin::TeamFile)
        } else if foreign.is_some() {
            stub.is_none_or(|s| s.identity_file.is_none())
                .then_some(KeyOrigin::Import)
        } else {
            o.identity_file
                .as_deref()
                .filter(|v| self.key_paths.is_imported(v))
                .map(|_| KeyOrigin::Import)
        };
        let foreign_identity_files = match (key_origin, o.identity_file.as_deref()) {
            (Some(origin), Some(raw)) if !raw.eq_ignore_ascii_case("none") => {
                vec![ForeignKeyFile {
                    path: expand_tilde(&tk.expand(raw), home),
                    origin,
                }]
            }
            _ => Vec::new(),
        };

        let jump_spec = o
            .proxy_jump
            .clone()
            .or_else(|| lookup.first_value("proxyjump").map(str::to_string));
        let mut proxy_jump = Vec::new();
        if let Some(spec) = jump_spec {
            let spec = tk.expand(&spec);
            if !spec.eq_ignore_ascii_case("none") {
                for hop in spec.split(',').map(str::trim).filter(|h| !h.is_empty()) {
                    // In a linked file a jump host of the same file comes first.
                    let same_file = linked_file
                        .map(|f| crate::linked::linked_id(f, hop))
                        .filter(|id| self.linked_ssh(id).is_some());
                    let hop = same_file.as_deref().unwrap_or(hop);
                    proxy_jump.push(self.resolve_depth(hop, depth + 1)?);
                }
            }
        }

        let (known_hosts, read_only_known_hosts) =
            known_hosts_files(&lookup, &tk, home, self.own_known_hosts.as_ref());

        let source = match (own.is_some(), in_ssh_config, &foreign) {
            _ if linked.is_some() => ConnectionSource::Linked,
            (_, _, Some((_, ForeignSource::Putty))) => ConnectionSource::Putty,
            (_, _, Some((_, ForeignSource::SuperPutty))) => ConnectionSource::SuperPutty,
            (true, true, _) => ConnectionSource::SshConfigWithOverrides,
            (false, true, _) => ConnectionSource::SshConfig,
            _ => ConnectionSource::Own,
        };

        // A password stored for a connection of a linked file goes only to the target it was stored for.
        let mut password_secret = o.password_secret.clone();
        let mut password_target_changed = false;
        if linked.is_some() && password_secret.is_some() {
            let now = crate::linked::ssh_binding_target(&user, &hostname, port);
            if self
                .linked
                .files
                .binding(crate::linked_team::TeamKind::Ssh, input)
                != Some(now.as_str())
            {
                password_secret = None;
                password_target_changed = true;
            }
        }

        Ok(ResolvedHost {
            alias: input.to_string(),
            hostname,
            port,
            user,
            identity_files,
            foreign_identity_files,
            identities_only: flag(&lookup, "identitiesonly", false),
            identity_agent: lookup.first_value("identityagent").map(str::to_string),
            proxy_jump,
            preferred_auth: preferred_auth(&lookup),
            pubkey_auth: flag(&lookup, "pubkeyauthentication", true),
            password_auth: flag(&lookup, "passwordauthentication", true),
            kbd_interactive_auth: flag(&lookup, "kbdinteractiveauthentication", true),
            keepalive_interval: lookup
                .first_value("serveraliveinterval")
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_secs),
            keepalive_count_max: lookup
                .first_value("serveralivecountmax")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_ALIVE_COUNT),
            connect_timeout: positive_secs(&lookup, "connecttimeout"),
            user_known_hosts_files: known_hosts,
            read_only_known_hosts_files: read_only_known_hosts,
            strict_host_key_checking: strict_host_key_checking(&lookup),
            add_keys_to_agent: lookup.first_value("addkeystoagent").map(str::to_string),
            source,
            app: HostAppSettings {
                shell: o.shell.clone(),
                init_script: o.init_script.clone(),
                font_family: o.font_family.clone(),
                font_size: o.font_size,
                theme: o.theme.clone(),
                durable: o.durable,
                durable_orphan: o.durable_orphan,
                helper: o.helper,
                helper_update: o.helper_update,
                password_secret,
                passphrase_secret: o.passphrase_secret.clone(),
                password_target_changed,
            },
        })
    }
}

/// The identity files: those of the own entry, then those of `~/.ssh/config`, expanded, without `none` and
/// without repeats.
fn identity_files(o: &OwnSsh, lookup: &Lookup, tk: &Tokens, home: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    let own_ident = o.identity_file.iter().map(String::as_str);
    let cfg_ident = lookup
        .all("identityfile")
        .filter_map(|v| v.first().map(String::as_str));
    for raw in own_ident.chain(cfg_ident) {
        if raw.eq_ignore_ascii_case("none") {
            continue;
        }
        let p = expand_tilde(&tk.expand(raw), home);
        if !files.contains(&p) {
            files.push(p);
        }
    }
    files
}

/// A `yes`/`no` option of `~/.ssh/config`; `default` when it is missing or has another value.
fn flag(lookup: &Lookup, key: &str, default: bool) -> bool {
    match lookup
        .first_value(key)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("yes" | "true") => true,
        Some("no" | "false") => false,
        _ => default,
    }
}

/// A number of seconds of `~/.ssh/config`; `None` when it is missing, not a number or 0.
fn positive_secs(lookup: &Lookup, key: &str) -> Option<Duration> {
    lookup
        .first_value(key)
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
}

/// `PreferredAuthentications` in lower case, or the default order.
fn preferred_auth(lookup: &Lookup) -> Vec<String> {
    lookup
        .first_value("preferredauthentications")
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_AUTH.iter().map(|s| s.to_string()).collect())
}

/// The known-hosts files to write and those only to read. An explicitly configured `UserKnownHostsFile` (also
/// `none`) is used as it is; otherwise the program's own file (if set) is written and the shared files of
/// `~/.ssh` are only read, or, without an own file, the shared files are used.
fn known_hosts_files(
    lookup: &Lookup,
    tk: &Tokens,
    home: &Path,
    own_known_hosts: Option<&PathBuf>,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    if let Some(v) = lookup.first("userknownhostsfile") {
        let files = v
            .iter()
            .filter(|f| !f.eq_ignore_ascii_case("none"))
            .map(|f| expand_tilde(&tk.expand(f), home))
            .collect();
        return (files, Vec::new());
    }
    let shared = vec![
        home.join(".ssh").join("known_hosts"),
        home.join(".ssh").join("known_hosts2"),
    ];
    match own_known_hosts {
        Some(own) => (vec![own.clone()], shared),
        None => (shared, Vec::new()),
    }
}

/// `StrictHostKeyChecking`; `Ask` when it is missing or unknown.
fn strict_host_key_checking(lookup: &Lookup) -> StrictHostKeyChecking {
    match lookup
        .first_value("stricthostkeychecking")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("yes" | "true") => StrictHostKeyChecking::Yes,
        Some("no" | "false" | "off") => StrictHostKeyChecking::No,
        Some("accept-new") => StrictHostKeyChecking::AcceptNew,
        _ => StrictHostKeyChecking::Ask,
    }
}

/// Values for the `%` substitutions of `ssh_config`.
struct Tokens {
    h: String,
    p: String,
    r: String,
    u: String,
    d: String,
    n: String,
}

impl Tokens {
    /// Replaces `%h %p %r %u %d %n %%`; unknown tokens stay as they are.
    fn expand(&self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('h') => out.push_str(&self.h),
                Some('p') => out.push_str(&self.p),
                Some('r') => out.push_str(&self.r),
                Some('u') => out.push_str(&self.u),
                Some('d') => out.push_str(&self.d),
                Some('n') => out.push_str(&self.n),
                Some('%') => out.push('%'),
                Some(other) => {
                    out.push('%');
                    out.push(other);
                }
                None => out.push('%'),
            }
        }
        out
    }
}

/// The complete connection list: local shells, WSL distributions (pass an empty slice if not
/// asked for), SSH hosts and RDP entries.
pub fn all_connections(
    shells: &[ShellProfile],
    wsl: &[WslDistribution],
    connections: &Connections,
) -> Vec<ConnectionEntry> {
    let mut out: Vec<ConnectionEntry> = shells
        .iter()
        .map(|s| ConnectionEntry {
            id: s.id.clone(),
            name: s.name.clone(),
            source: ConnectionSource::Local,
            kind: ConnectionKind::Local,
            tags: Vec::new(),
            file: None,
        })
        .collect();
    out.extend(wsl.iter().map(|d| ConnectionEntry {
        id: d.name.clone(),
        name: d.name.clone(),
        source: ConnectionSource::Wsl,
        kind: ConnectionKind::Wsl,
        tags: connections.wsl_tags(&d.name),
        file: None,
    }));
    out.extend(connections.entries());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testutil::TempDir;

    struct Env {
        _dir: TempDir,
        paths: Paths,
        loc: SshLocations,
    }

    fn env(tag: &str, ssh: &str, own: &str) -> Env {
        let dir = TempDir::new(tag);
        let home = dir.0.join("home");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh").join("config"), ssh).unwrap();
        let paths = Paths::in_home(dir.0.join("app"));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.connections_file(), own).unwrap();
        let loc = SshLocations::with_home(&home);
        Env {
            _dir: dir,
            paths,
            loc,
        }
    }

    impl Env {
        fn conns(&self) -> Connections {
            Connections::load(&self.paths, &self.loc)
        }
    }

    fn foreign(list: &[(&str, &[(&str, &str)])], sp: &str) -> Arc<ForeignSessions> {
        let raws: Vec<crate::putty::PuttyRaw> = list
            .iter()
            .map(|(n, v)| crate::putty::PuttyRaw {
                name: (*n).to_owned(),
                values: v
                    .iter()
                    .map(|(k, x)| ((*k).to_owned(), (*x).to_owned()))
                    .collect(),
            })
            .collect();
        let sp = crate::putty::parse_superputty(sp).unwrap_or_default();
        Arc::new(ForeignSessions {
            putty: crate::putty::putty_list(&raws),
            superputty: crate::putty::superputty_list(&sp, &raws),
            putty_found: true,
            ..ForeignSessions::default()
        })
    }

    #[test]
    fn putty_sessions_are_listed_resolved_and_never_push_anything_aside() {
        let e = env(
            "foreign",
            "Host web\n  HostName web.example.test\n  User deploy\n",
            "[[ssh]]\nname = \"db\"\nhost = \"db.example.test\"\nuser = \"pg\"\n",
        );
        let mut c = e.conns();
        c.set_foreign(foreign(
            &[
                // Same target as `web` of ~/.ssh/config: not listed twice.
                ("web-copy", &[("HostName", "deploy@web.example.test")]),
                // Same name as the own `db`, another target: listed (own first when typed).
                ("db", &[("HostName", "db2.example.test"), ("PortNumber", "2222")]),
                ("jump", &[("HostName", "j.example.test"), ("PublicKeyFile", r"C:\Keys\j.ppk"), ("UserName", "ops")]),
                ("tel", &[("HostName", "t.example.test"), ("Protocol", "telnet")]),
            ],
            "<ArrayOfSessionData><SessionData SessionId=\"A/j2\" SessionName=\"j2\" Host=\"j.example.test\" Port=\"22\" Proto=\"SSH\" Username=\"ops\" /><SessionData SessionId=\"B/x\" SessionName=\"x\" Host=\"x.example.test\" Proto=\"SSH\" /></ArrayOfSessionData>",
        ));
        let entries = c.entries();
        let ids: Vec<(&str, ConnectionSource)> =
            entries.iter().map(|e| (e.id.as_str(), e.source)).collect();
        assert_eq!(
            ids,
            [
                ("web", ConnectionSource::SshConfig),
                ("db", ConnectionSource::Own),
                ("putty:db", ConnectionSource::Putty),
                ("putty:jump", ConnectionSource::Putty),
                ("superputty:B/x", ConnectionSource::SuperPutty),
            ]
        );
        let x = entries.iter().find(|e| e.id == "superputty:B/x").unwrap();
        assert_eq!(
            (x.name.as_str(), x.tags.as_slice()),
            ("x", &["B".to_owned()][..])
        );
        // The own name comes first; the session resolves by its id.
        assert_eq!(c.resolve_ssh("db").unwrap().hostname, "db.example.test");
        let h = c.resolve_ssh("putty:db").unwrap();
        assert_eq!((h.hostname.as_str(), h.port), ("db2.example.test", 2222));
        assert_eq!(h.source, ConnectionSource::Putty);
        let j = c.resolve_ssh("putty:jump").unwrap();
        assert_eq!(j.user, "ops");
        assert_eq!(j.identity_files, [PathBuf::from(r"C:\Keys\j.ppk")]);
        // Hidden sessions (same target, other protocol) still resolve or say why not.
        assert_eq!(
            c.resolve_ssh("putty:web-copy").unwrap().hostname,
            "web.example.test"
        );
        assert_eq!(
            c.resolve_ssh("superputty:A/j2").unwrap().source,
            ConnectionSource::SuperPutty
        );
        assert_eq!(
            c.resolve_ssh("putty:tel"),
            Err(ResolveError::UnknownSession("putty:tel".into()))
        );
        assert_eq!(
            c.resolve_ssh("putty:gone"),
            Err(ResolveError::UnknownSession("putty:gone".into()))
        );
        // Nothing left out: no lines.
        assert!(c.foreign_unused("putty:jump").is_empty());
        assert!(c.foreign_unused("db").is_empty());
        // As an own entry: the values of the session, its name.
        let o = c.foreign_as_own("putty:db").unwrap();
        assert_eq!((o.name.as_str(), o.port), ("db", Some(2222)));
        // Nothing read: nothing listed, the ids say they are unknown.
        let plain = e.conns();
        assert_eq!(plain.entries().len(), 2);
        assert!(matches!(
            plain.resolve_ssh("putty:db"),
            Err(ResolveError::UnknownSession(_))
        ));
    }

    #[test]
    fn what_a_direct_connection_leaves_out_is_said() {
        let e = env("foreign-unused", "", "");
        let mut c = e.conns();
        c.set_foreign(foreign(
            &[(
                "office",
                &[
                    ("HostName", "office.example.test"),
                    ("ProxyMethod", "2"),
                    ("PortForwardings", "L8080=localhost:80"),
                    ("RemoteCommand", "tmux attach"),
                ],
            )],
            "<ArrayOfSessionData><SessionData SessionId=\"A/via\" SessionName=\"via\" Host=\"v.example.test\" Proto=\"SSH\" PuttySession=\"office\" /></ArrayOfSessionData>",
        ));
        let de = |id: &str| -> Vec<String> {
            c.foreign_unused(id)
                .iter()
                .map(|t| t.resolve_in(tangram_i18n::Lang::De))
                .collect()
        };
        assert_eq!(
            de("putty:office"),
            [
                "Der in PuTTY eingestellte Proxy wird nicht verwendet, die Verbindung geht direkt.",
                "Die in PuTTY eingestellten Port-Weiterleitungen werden nicht eingerichtet.",
                "Der in PuTTY eingestellte Befehl nach der Anmeldung wird nicht ausgeführt, es startet die Login-Shell.",
            ]
        );
        // A SuperPuTTY session takes them from the PuTTY session it names.
        let via = de("superputty:A/via");
        assert_eq!(via.len(), 3);
        assert!(via[0].contains("SuperPuTTY"), "{via:?}");
        // It still connects, directly.
        let h = c.resolve_ssh("putty:office").unwrap();
        assert_eq!((h.hostname.as_str(), h.port), ("office.example.test", 22));
        assert!(h.proxy_jump.is_empty());
    }

    #[test]
    fn answers_for_a_putty_session_stay_with_the_session() {
        // Written when the user answered the helper or durable question for the session.
        let e = env(
            "foreign-stub",
            "",
            "[[ssh]]\nname = \"putty:db\"\ndurable = false\nhelper = true\n",
        );
        let mut c = e.conns();
        c.set_foreign(foreign(
            &[("db", &[("HostName", "pg@db.example.test")])],
            "",
        ));
        let entries = c.entries();
        let ids: Vec<(&str, ConnectionSource)> =
            entries.iter().map(|e| (e.id.as_str(), e.source)).collect();
        assert_eq!(ids, [("putty:db", ConnectionSource::Putty)]);
        let h = c.resolve_ssh("putty:db").unwrap();
        assert_eq!(
            (h.hostname.as_str(), h.user.as_str(), h.source),
            ("db.example.test", "pg", ConnectionSource::Putty)
        );
        assert!(c.existing_targets().is_empty());
        assert!(c.foreign_unused("putty:db").is_empty());
        // Without the session the answers alone are no connection.
        let plain = e.conns();
        assert!(plain.entries().is_empty());
        assert!(matches!(
            plain.resolve_ssh("putty:db"),
            Err(ResolveError::UnknownSession(_))
        ));
    }

    #[test]
    fn rdp_target_syntax() {
        let p = |s: &str| parse_rdp_target(s).map(|t| (t.domain, t.user, t.host, t.port));
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(p("rdp://pc"), Ok((None, None, "pc".into(), None)));
        assert_eq!(
            p("RDP://Admin@pc.example:3390"),
            Ok((None, some("Admin"), "pc.example".into(), Some(3390)))
        );
        assert_eq!(
            p(r"  rdp://CORP\bob@10.0.0.5  "),
            Ok((some("CORP"), some("bob"), "10.0.0.5".into(), None))
        );
        assert_eq!(
            p("rdp://bob@corp.example@pc:1"),
            Ok((None, some("bob@corp.example"), "pc".into(), Some(1)))
        );
        assert_eq!(
            p("rdp://u@[::1]:3391"),
            Ok((None, some("u"), "::1".into(), Some(3391)))
        );
        assert_eq!(
            p("rdp://[fe80::1]"),
            Ok((None, None, "fe80::1".into(), None))
        );
        for bad in [
            "",
            "pc",
            "user@pc",
            "ssh://u@pc",
            "rdp://",
            "rdp://u@",
            "rdp://@pc",
            "rdp://pc:0",
            "rdp://pc:70000",
            "rdp://pc:x",
            "rdp://a b",
            "rdp://u@pc/path",
            "rdp://rdp://pc",
            r"rdp://\u@pc",
            r"rdp://D\@pc",
            r"rdp://u@D\pc",
            "rdp://[::1",
        ] {
            assert!(p(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn target_syntax() {
        let t = parse_target("alice@host.example:2200").unwrap();
        assert_eq!(
            (t.user.as_deref(), t.host.as_str(), t.port),
            (Some("alice"), "host.example", Some(2200))
        );
        let t = parse_target("host").unwrap();
        assert_eq!((t.user, t.host, t.port), (None, "host".into(), None));
        let t = parse_target("ssh://u@[::1]:22").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("::1", Some(22)));
        assert_eq!(parse_target("fe80::1").unwrap().host, "fe80::1");
        assert!(matches!(
            parse_target("h:abc"),
            Err(ResolveError::InvalidPort(_))
        ));
        assert!(matches!(
            parse_target("h:0"),
            Err(ResolveError::InvalidPort(_))
        ));
        assert_eq!(parse_target("  "), Err(ResolveError::Empty));
        assert_eq!(parse_target("u@"), Err(ResolveError::Empty));
    }

    #[test]
    fn resolves_alias_with_tokens_and_defaults() {
        let e = env(
            "res-alias",
            "Host web\n HostName %h.example.org\n User deploy\n Port 2222\n IdentityFile ~/.ssh/%r_%h\n IdentityFile none\n IdentitiesOnly yes\n ServerAliveInterval 30\n ConnectTimeout 5\n StrictHostKeyChecking accept-new\n PasswordAuthentication no\nHost *\n User ignored\n ServerAliveCountMax 5\n",
            "",
        );
        let c = e.conns();
        assert_eq!(c.entries().len(), 1);
        let h = c.resolve_ssh("web").unwrap();
        assert_eq!(h.alias, "web");
        assert_eq!(h.hostname, "web.example.org");
        assert_eq!((h.port, h.user.as_str()), (2222, "deploy"));
        assert_eq!(
            h.identity_files,
            [e.loc.home.join(".ssh").join("deploy_web.example.org")]
        );
        assert!(h.identities_only);
        assert_eq!(h.keepalive_interval, Some(Duration::from_secs(30)));
        assert_eq!(h.keepalive_count_max, 5);
        assert_eq!(h.connect_timeout, Some(Duration::from_secs(5)));
        assert_eq!(h.strict_host_key_checking, StrictHostKeyChecking::AcceptNew);
        assert!(!h.password_auth && h.pubkey_auth && h.kbd_interactive_auth);
        assert_eq!(h.source, ConnectionSource::SshConfig);
        assert_eq!(
            h.preferred_auth,
            ["publickey", "keyboard-interactive", "password"]
        );
        assert_eq!(h.user_known_hosts_files.len(), 2);
        assert!(h.read_only_known_hosts_files.is_empty());
    }

    #[test]
    fn known_hosts_files_in_normal_and_portable_mode() {
        let e = env(
            "res-known-hosts",
            "Host plain
 HostName a.example.org

Host own
 HostName b.example.org
 UserKnownHostsFile ~/kh/one /abs/two

Host off
 HostName c.example.org
 UserKnownHostsFile none

Host viajump
 HostName d.example.org
 ProxyJump plain
",
            "",
        );
        let ssh = e.loc.home.join(".ssh");
        let shared = vec![ssh.join("known_hosts"), ssh.join("known_hosts2")];

        // Normal mode (also with TANGRAM_HOME): ~/.ssh/known_hosts is read and written.
        let c = e.conns();
        assert_eq!(c.own_known_hosts, None);
        let h = c.resolve_ssh("plain").unwrap();
        assert_eq!(h.user_known_hosts_files, shared);
        assert!(h.read_only_known_hosts_files.is_empty());

        // Portable mode: the own file in the data folder is written, the shared ones only read.
        let paths = Paths {
            mode: PathMode::Portable,
            ..e.paths.clone()
        };
        let c = Connections::load(&paths, &e.loc);
        let own = paths.config_dir.join("known_hosts");
        assert_eq!(c.own_known_hosts.as_ref(), Some(&own));
        assert_eq!(
            Connections::empty_for(&paths).own_known_hosts,
            Some(own.clone())
        );
        assert_eq!(Connections::empty_for(&e.paths).own_known_hosts, None);
        for name in ["plain", "user@typed.example.org:2200"] {
            let h = c.resolve_ssh(name).unwrap();
            assert_eq!(
                h.user_known_hosts_files,
                std::slice::from_ref(&own),
                "{name}"
            );
            assert_eq!(h.read_only_known_hosts_files, shared, "{name}");
        }
        // Jump hosts get the same files.
        let h = c.resolve_ssh("viajump").unwrap();
        assert_eq!(
            h.proxy_jump[0].user_known_hosts_files,
            std::slice::from_ref(&own)
        );
        assert_eq!(h.proxy_jump[0].read_only_known_hosts_files, shared);
        // An explicit UserKnownHostsFile is used as configured, in both modes.
        for c in [e.conns(), Connections::load(&paths, &e.loc)] {
            let h = c.resolve_ssh("own").unwrap();
            assert_eq!(
                h.user_known_hosts_files,
                [e.loc.home.join("kh").join("one"), PathBuf::from("/abs/two")]
            );
            assert!(h.read_only_known_hosts_files.is_empty());
            let h = c.resolve_ssh("off").unwrap();
            assert!(h.user_known_hosts_files.is_empty());
            assert!(h.read_only_known_hosts_files.is_empty());
        }
    }

    #[test]
    fn server_alive_interval_zero_means_off_not_unset() {
        let e = env(
            "res-keepalive",
            "Host off
 HostName a.example.org
 ServerAliveInterval 0
Host unset
 HostName b.example.org
",
            "",
        );
        let c = e.conns();
        assert_eq!(
            c.resolve_ssh("off").unwrap().keepalive_interval,
            Some(Duration::ZERO)
        );
        assert_eq!(c.resolve_ssh("unset").unwrap().keepalive_interval, None);
    }

    #[test]
    fn jump_hosts_keep_their_own_server_alive_settings() {
        let e = env(
            "res-keepalive-jump",
            "Host target
 ProxyJump bastion
 ServerAliveInterval 0
Host bastion
 HostName b.example.org
 ServerAliveInterval 15
 ServerAliveCountMax 2
",
            "",
        );
        let h = e.conns().resolve_ssh("target").unwrap();
        assert_eq!(h.keepalive_interval, Some(Duration::ZERO));
        assert_eq!(h.keepalive_count_max, 3);
        let j = &h.proxy_jump[0];
        assert_eq!(j.keepalive_interval, Some(Duration::from_secs(15)));
        assert_eq!(j.keepalive_count_max, 2);
    }

    #[test]
    fn typed_target_uses_matching_patterns_and_typed_values_win() {
        let e = env(
            "res-typed",
            "Host *.example.org\n User fromcfg\n Port 2200\n",
            "",
        );
        let c = e.conns();
        let h = c.resolve_ssh("bob@x.example.org:2300").unwrap();
        assert_eq!((h.user.as_str(), h.port), ("bob", 2300));
        assert_eq!(h.hostname, "x.example.org");
        assert_eq!(h.source, ConnectionSource::Own);
        let h = c.resolve_ssh("x.example.org").unwrap();
        assert_eq!((h.user.as_str(), h.port), ("fromcfg", 2200));
        let h = c.resolve_ssh("other").unwrap();
        assert_eq!((h.user.as_str(), h.port), ("localuser", 22));
        assert!(c.resolve_ssh("h:99999").is_err());
    }

    #[test]
    fn own_entry_overrides_only_set_fields() {
        let e = env(
            "res-override",
            "Host web\n HostName web.example.org\n User deploy\n Port 2222\n",
            "[[ssh]]\nname = \"web\"\nport = 22\ntheme = \"Dark\"\nidentity_file = \"~/k\"\n\n[[ssh]]\nname = \"mine\"\nhost = \"m.example.org\"\n",
        );
        let c = e.conns();
        let h = c.resolve_ssh("web").unwrap();
        assert_eq!(h.hostname, "web.example.org");
        assert_eq!((h.user.as_str(), h.port), ("deploy", 22));
        assert_eq!(h.source, ConnectionSource::SshConfigWithOverrides);
        assert_eq!(h.app.theme.as_deref(), Some("Dark"));
        assert_eq!(h.identity_files, [e.loc.home.join("k")]);

        let m = c.resolve_ssh("mine").unwrap();
        assert_eq!(m.hostname, "m.example.org");
        assert_eq!(m.source, ConnectionSource::Own);

        let sources: Vec<_> = c
            .entries()
            .iter()
            .map(|x| (x.id.clone(), x.source))
            .collect();
        assert_eq!(
            sources,
            [
                ("web".to_string(), ConnectionSource::SshConfigWithOverrides),
                ("mine".to_string(), ConnectionSource::Own)
            ]
        );
    }

    #[test]
    fn own_entry_with_alias_as_host_resolves_like_ssh() {
        let e = env(
            "res-own-alias",
            "Host web1\n HostName 10.0.0.5\n User deploy\n Port 2222\n IdentityFile ~/.ssh/web_key\n ProxyJump bastion\n\
             Host bastion\n HostName b.example.org\n User bu\n\
             Host *.lab\n HostName %h.example.org\n User labuser\n\
             Host *\n ServerAliveInterval 7\n",
            "[[ssh]]\nname = \"plain\"\nhost = \"web1\"\n\n\
             [[ssh]]\nname = \"mine\"\nhost = \"web1\"\nuser = \"me\"\nport = 22\nidentity_file = \"~/own_key\"\nproxy_jump = \"none\"\n\n\
             [[ssh]]\nname = \"pat\"\nhost = \"db.lab\"\n\n\
             [[ssh]]\nname = \"ignored\"\nhost = \"web1\"\nignore_ssh_config = true\n",
        );
        let c = e.conns();
        // Everything from the alias.
        let h = c.resolve_ssh("plain").unwrap();
        assert_eq!(h.alias, "plain");
        assert_eq!(h.hostname, "10.0.0.5");
        assert_eq!((h.user.as_str(), h.port), ("deploy", 2222));
        assert_eq!(h.identity_files, [e.loc.home.join(".ssh").join("web_key")]);
        assert_eq!(h.proxy_jump.len(), 1);
        assert_eq!(h.proxy_jump[0].hostname, "b.example.org");
        assert_eq!(h.keepalive_interval, Some(Duration::from_secs(7)));
        assert_eq!(h.source, ConnectionSource::Own);
        // The own fields win over the alias; the alias still gives the HostName.
        let h = c.resolve_ssh("mine").unwrap();
        assert_eq!(h.hostname, "10.0.0.5");
        assert_eq!((h.user.as_str(), h.port), ("me", 22));
        assert_eq!(
            h.identity_files,
            [
                e.loc.home.join("own_key"),
                e.loc.home.join(".ssh").join("web_key")
            ]
        );
        assert!(h.proxy_jump.is_empty());
        // A pattern counts as well, with `%h` the name in the field.
        let h = c.resolve_ssh("pat").unwrap();
        assert_eq!(h.hostname, "db.lab.example.org");
        assert_eq!(h.user, "labuser");
        // `ignore_ssh_config`: the field stays a plain host name.
        let h = c.resolve_ssh("ignored").unwrap();
        assert_eq!(h.hostname, "web1");
        assert_eq!((h.user.as_str(), h.port), ("localuser", 22));
    }

    #[test]
    fn own_entry_host_without_matching_alias_stays_a_host_name() {
        let e = env(
            "res-own-noalias",
            "Host web1\n HostName 10.0.0.5\n Port 2222\n",
            "[[ssh]]\nname = \"x\"\nhost = \"10.1.1.1\"\n\n[[ssh]]\nname = \"web1\"\nhost = \"other.example.org\"\n",
        );
        let c = e.conns();
        let h = c.resolve_ssh("x").unwrap();
        assert_eq!((h.hostname.as_str(), h.port), ("10.1.1.1", 22));
        // A deviation of an alias: `host` replaces HostName, the rest of the alias stays.
        let h = c.resolve_ssh("web1").unwrap();
        assert_eq!((h.hostname.as_str(), h.port), ("other.example.org", 2222));
        assert_eq!(h.source, ConnectionSource::SshConfigWithOverrides);
    }

    #[test]
    fn ignore_ssh_config_skips_patterns() {
        let e = env(
            "res-ignore",
            "Host *\n User cfg\n Port 99\n",
            "[[ssh]]\nname = \"x\"\nhost = \"h\"\nignore_ssh_config = true\n",
        );
        let h = e.conns().resolve_ssh("x").unwrap();
        assert_eq!((h.user.as_str(), h.port), ("localuser", 22));
    }

    #[test]
    fn remembered_target_entry_resolves_like_typed_input() {
        let e = env(
            "res-remembered",
            "Host *.example.org\n IdentityFile ~/k\n",
            "[[ssh]]\nname = \"bob@x.example.org:2300\"\nhost = \"x.example.org\"\nuser = \"bob\"\nport = 2300\n",
        );
        let h = e.conns().resolve_ssh("bob@x.example.org:2300").unwrap();
        assert_eq!(
            (h.hostname.as_str(), h.user.as_str(), h.port),
            ("x.example.org", "bob", 2300)
        );
        assert_eq!(h.identity_files.len(), 1);
    }

    #[test]
    fn proxy_jump_chain_is_resolved_and_loops_fail() {
        let e = env(
            "res-jump",
            "Host target\n ProxyJump bastion,ops@jump2:2022\nHost bastion\n HostName b.example.org\n User bu\nHost loop1\n ProxyJump loop2\nHost loop2\n ProxyJump loop1\nHost direct\n ProxyJump none\nHost d*\n ProxyJump bastion\n",
            "",
        );
        let c = e.conns();
        let h = c.resolve_ssh("target").unwrap();
        assert_eq!(h.proxy_jump.len(), 2);
        assert_eq!(h.proxy_jump[0].hostname, "b.example.org");
        assert_eq!(h.proxy_jump[0].user, "bu");
        assert_eq!(h.proxy_jump[1].user, "ops");
        assert_eq!(h.proxy_jump[1].port, 2022);
        assert_eq!(c.resolve_ssh("loop1"), Err(ResolveError::ProxyChainTooDeep));
        assert!(c.resolve_ssh("direct").unwrap().proxy_jump.is_empty());
    }

    #[test]
    fn match_warns_and_invalid_connections_toml_is_a_warning() {
        let e = env(
            "res-warn",
            "Match exec \"x\"\n User evil\nHost a\n",
            "[[ssh]\n",
        );
        let c = e.conns();
        assert_eq!(c.warnings.len(), 2);
        assert!(c.own.ssh.is_empty());
        assert_eq!(c.resolve_ssh("a").unwrap().user, "localuser");
    }

    #[test]
    fn rdp_entries_are_listed_and_all_connections_merge() {
        let e = env(
            "res-all",
            "Host a\n",
            "[[rdp]]\nname = \"pc\"\nhost = \"h\"\n",
        );
        let shells = vec![ShellProfile {
            id: "pwsh".into(),
            name: "PowerShell".into(),
            program: "pwsh.exe".into(),
            args: vec![],
            cwd: None,
            env: Default::default(),
            builtin: true,
            admin: false,
        }];
        let wsl = vec![WslDistribution::new("Debian", false)];
        let all = all_connections(&shells, &wsl, &e.conns());
        let kinds: Vec<_> = all.iter().map(|c| (c.kind, c.source)).collect();
        assert_eq!(
            kinds,
            [
                (ConnectionKind::Local, ConnectionSource::Local),
                (ConnectionKind::Wsl, ConnectionSource::Wsl),
                (ConnectionKind::Ssh, ConnectionSource::SshConfig),
                (ConnectionKind::Rdp, ConnectionSource::Own),
            ]
        );
    }

    /// Key files of sessions of PuTTY and SuperPuTTY and of imported entries count as imported; the
    /// user's own entries (and his answers over a session) do not.
    #[test]
    fn key_files_of_imports_are_marked_as_foreign() {
        let e = env(
            "import-keys",
            "",
            "[[ssh]]\nname = \"mine\"\nhost = \"m.test\"\nidentity_file = '\\\\srv\\share\\mine'\n",
        );
        let mut c = e.conns();
        c.set_foreign(foreign(
            &[(
                "db",
                &[
                    ("HostName", "db.test"),
                    ("PublicKeyFile", r"\\srv\share\db.ppk"),
                ],
            )],
            "",
        ));
        let h = c.resolve_ssh("putty:db").unwrap();
        assert_eq!(
            h.foreign_identity_files,
            [ForeignKeyFile {
                path: PathBuf::from(r"\\srv\share\db.ppk"),
                origin: KeyOrigin::Import
            }]
        );
        // Typed by the user himself.
        assert!(
            c.resolve_ssh("mine")
                .unwrap()
                .foreign_identity_files
                .is_empty()
        );

        // An import writes the entry and remembers its key file as imported.
        let entry = OwnSsh {
            name: "moba".into(),
            host: Some("moba.test".into()),
            identity_file: Some(r"\\srv@SSL\x\k".into()),
            ..OwnSsh::default()
        };
        crate::own::import_entries(&e.paths, &[ImportEntry::Ssh(entry.clone())]).unwrap();
        let c = e.conns();
        let h = c.resolve_ssh("moba").unwrap();
        assert_eq!(
            h.foreign_identity_files,
            [ForeignKeyFile {
                path: PathBuf::from(r"\\srv@SSL\x\k"),
                origin: KeyOrigin::Import
            }]
        );
        // The user changes the key file of the entry: from now on it is his.
        crate::own::upsert_ssh(
            &e.paths,
            OwnSsh {
                identity_file: Some(r"\\srv@SSL\x\other".into()),
                ..entry
            },
        )
        .unwrap();
        assert!(
            e.conns()
                .resolve_ssh("moba")
                .unwrap()
                .foreign_identity_files
                .is_empty()
        );
    }
}
