//! Sessions of PuTTY and SuperPuTTY, only read: shown as connections of their own source and taken over by the
//! import ([`crate::mobaxterm::plan`]). Nothing is ever written there.
//!
//! - **PuTTY** keeps its sessions in the registry (`HKCU\Software\SimonTatham\PuTTY\Sessions`, one key per
//!   session, its name `%`-encoded) or, on Unix, in `~/.putty/sessions` (one file per session, `Key=Value`
//!   lines). Only the values in [`PUTTY_VALUES`] are read; PuTTY also stores a proxy password there, which is
//!   never looked at.
//! - **SuperPuTTY** keeps its sessions in `Sessions.XML` of its settings folder (an `ArrayOfSessionData` with
//!   one `SessionData` element per session, its fields as attributes). A session names a PuTTY session that
//!   gives what it lacks (user, key). Its extra arguments may hold a password (`-pw`): they are only looked at
//!   for whether they exist, never kept, shown or run.
//!
//! The parsers have no I/O; the readers below them read the registry or a file the caller found. The caller
//! runs them on a thread of its own: neither the start nor the UI ever waits for them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tangram_i18n::Text;
use tangram_i18n::t::putty as m;

use crate::mobaxterm::{self, ImportNote, MxFile, MxKind, MxSession};

/// Start of the id of a PuTTY session in the connection lists (and in saved blocks): `putty:<name>`.
pub(crate) const PUTTY_PREFIX: &str = "putty:";
/// Start of the id of a SuperPuTTY session: `superputty:<SessionId>`.
pub(crate) const SUPERPUTTY_PREFIX: &str = "superputty:";
/// PuTTY's defaults for new sessions: not a session to show.
pub(crate) const DEFAULT_SETTINGS: &str = "Default Settings";
/// The file of SuperPuTTY's sessions in its settings folder.
pub(crate) const SESSIONS_FILE: &str = "Sessions.XML";
/// The largest `Sessions.XML` or `user.config` that is read.
pub(crate) const MAX_FILE_SIZE: u64 = 32 * 1024 * 1024;
/// The most sessions taken from one source (protects against a broken registry or file).
pub(crate) const MAX_SESSIONS: usize = 20_000;
/// Tests only: where the PuTTY sessions are read instead of PuTTY's own place. On Windows a key below
/// `HKEY_CURRENT_USER` (`Software\TangramTest\…\Sessions`), on Unix a folder.
pub const SESSIONS_ENV: &str = "TANGRAM_PUTTY_SESSIONS";
/// PuTTY's sessions below `HKEY_CURRENT_USER`.
pub const PUTTY_SESSIONS_KEY: &str = r"Software\SimonTatham\PuTTY\Sessions";

/// The values of a PuTTY session that are read. All others are never looked at (among them `ProxyPassword`).
pub(crate) const PUTTY_VALUES: [&str; 8] = [
    "HostName",
    "PortNumber",
    "UserName",
    "Protocol",
    "PublicKeyFile",
    "ProxyMethod",
    "RemoteCommand",
    "PortForwardings",
];

/// The values of [`PUTTY_VALUES`] that a session has (numbers as decimal text).
pub(crate) type PuttyValues = BTreeMap<String, String>;

/// One PuTTY session as stored: its decoded name and its values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PuttyRaw {
    /// Name of the session, decoded from the registry key name.
    pub name: String,
    /// The stored values of the session.
    pub values: PuttyValues,
}

impl PuttyRaw {
    fn value(&self, key: &str) -> &str {
        self.values.get(key).map_or("", |v| v.trim())
    }
}

/// Where a session comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeignSource {
    /// PuTTY (registry or session files).
    Putty,
    /// SuperPuTTY (`Sessions.XML`).
    SuperPutty,
}

impl ForeignSource {
    /// The name of the program (data: product names are never translated).
    pub fn label(self) -> Text {
        match self {
            Self::Putty => m::chip_putty(),
            Self::SuperPutty => m::chip_superputty(),
        }
    }
}

/// A session of PuTTY or SuperPuTTY.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignSession {
    /// The program the session comes from.
    pub source: ForeignSource,
    /// `putty:<name>` or `superputty:<SessionId>`: unique, also after a restart.
    pub id: String,
    /// The fields the import and the lists use (the folder of SuperPuTTY in `folder`).
    pub session: MxSession,
}

impl ForeignSession {
    /// Name of the session.
    pub fn name(&self) -> &str {
        &self.session.name
    }

    /// The tag of its folder (SuperPuTTY), like the import makes it.
    pub fn tags(&self) -> Vec<String> {
        mobaxterm::folder_tag(&self.session.folder)
            .into_iter()
            .collect()
    }

    /// What the session has set that a direct connection does not use (it connects anyway).
    pub fn unused(&self) -> Vec<Unused> {
        let s = &self.session;
        let mut out = Vec::new();
        if !matches!(s.proxy.trim(), "" | "0") {
            out.push(Unused::Proxy);
        }
        if s.notes.contains(&ImportNote::PortForwarding) {
            out.push(Unused::PortForwarding);
        }
        if !s.start_command.trim().is_empty() {
            out.push(Unused::StartCommand);
        }
        out
    }
}

/// A setting of a PuTTY or SuperPuTTY session that connecting to it directly leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unused {
    /// A proxy is configured.
    Proxy,
    /// Port forwardings are configured.
    PortForwarding,
    /// A command to run after login is configured.
    StartCommand,
}

impl Unused {
    /// The line that says so (in the row's tooltip and in the terminal when connecting).
    pub fn text(self, source: ForeignSource) -> Text {
        let place = source.label();
        match self {
            Self::Proxy => m::unused_proxy(place),
            Self::PortForwarding => m::unused_port_forwarding(place),
            Self::StartCommand => m::unused_start_command(place),
        }
    }
}

/// The name shown for a connection id: without `putty:` / `superputty:` (other ids as they are).
pub fn display_name(id: &str) -> &str {
    if let Some(rest) = id.strip_prefix(PUTTY_PREFIX) {
        rest
    } else if let Some(rest) = id.strip_prefix(SUPERPUTTY_PREFIX) {
        rest.rsplit('/').next().unwrap_or(rest)
    } else {
        // A connection of a linked connection file shows its own name as well.
        crate::linked::linked_display_name(id)
    }
}

/// Whether `id` names a session of PuTTY or SuperPuTTY.
pub fn is_foreign_id(id: &str) -> bool {
    id.starts_with(PUTTY_PREFIX) || id.starts_with(SUPERPUTTY_PREFIX)
}

/// Why SuperPuTTY's sessions could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForeignProblem {
    /// The file could not be read; the text is the OS message.
    Read(String),
    /// The file is larger than allowed; the number is its size in bytes.
    TooLarge(u64),
    /// The file is not well-formed XML (or ends early).
    Broken,
    /// The file has no `ArrayOfSessionData`.
    NotSessions,
}

impl ForeignProblem {
    /// Explanation for the user; `path` is the file that failed.
    pub fn text(&self, path: &Path) -> Text {
        let p = Text::data(path.display().to_string());
        match self {
            Self::Read(e) => m::err_read(Text::data(e.clone()), p),
            Self::TooLarge(bytes) => m::err_too_large(p, bytes.div_ceil(1024 * 1024)),
            Self::Broken => m::err_broken(p),
            Self::NotSessions => m::err_not_sessions(p),
        }
    }
}

/// What was read from PuTTY and SuperPuTTY.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForeignSessions {
    /// Every PuTTY session but "Default Settings", also those of other protocols.
    pub putty: Vec<ForeignSession>,
    /// Sessions of SuperPuTTY.
    pub superputty: Vec<ForeignSession>,
    /// PuTTY's sessions exist (the key or folder is there).
    pub putty_found: bool,
    /// The `Sessions.XML` read (or that could not be read).
    pub superputty_file: Option<PathBuf>,
    /// Why the file could not be read; `None` if it was read or there is none.
    pub superputty_problem: Option<ForeignProblem>,
}

impl ForeignSessions {
    /// Every session, PuTTY first.
    pub fn all(&self) -> impl Iterator<Item = &ForeignSession> {
        self.putty.iter().chain(&self.superputty)
    }

    /// The session with this id (exactly).
    pub fn find(&self, id: &str) -> Option<&ForeignSession> {
        if id.starts_with(PUTTY_PREFIX) {
            self.putty.iter().find(|s| s.id == id)
        } else if id.starts_with(SUPERPUTTY_PREFIX) {
            self.superputty.iter().find(|s| s.id == id)
        } else {
            None
        }
    }

    /// Whether there is no session.
    pub fn is_empty(&self) -> bool {
        self.putty.is_empty() && self.superputty.is_empty()
    }

    /// The sessions of `source` as an import file.
    pub fn file(&self, source: ForeignSource) -> MxFile {
        let list = match source {
            ForeignSource::Putty => &self.putty,
            ForeignSource::SuperPutty => &self.superputty,
        };
        MxFile {
            sessions: list.iter().map(|s| s.session.clone()).collect(),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// PuTTY

/// The name of a session from PuTTY's `%`-encoding (`Web%20Server` → `Web Server`): the bytes are UTF-8 if they
/// are valid UTF-8, else Windows-1252 (what an older PuTTY writes).
pub(crate) fn decode_session_name(raw: &str) -> String {
    let b = raw.as_bytes();
    let mut bytes = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = b.get(i + 1..i + 3)
            && let Ok(hex) = std::str::from_utf8(h)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            bytes.push(v);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    mobaxterm::decode_bytes(&bytes)
}

/// The values of a session file of PuTTY on Unix (`Key=Value` per line); only [`PUTTY_VALUES`] are kept.
#[cfg(any(unix, test))]
pub(crate) fn parse_putty_file(text: &str) -> PuttyValues {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| PUTTY_VALUES.contains(k))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Splits `user@host` (PuTTY takes the user from the host name, the last `@` separates).
fn split_user(host: &str) -> (Option<&str>, &str) {
    match host.rsplit_once('@') {
        Some((u, h)) => (Some(u.trim()).filter(|u| !u.is_empty()), h.trim()),
        None => (None, host.trim()),
    }
}

/// The kind of a PuTTY protocol name (missing: SSH, PuTTY's default).
fn putty_kind(protocol: &str) -> MxKind {
    match protocol.to_ascii_lowercase().as_str() {
        "" | "ssh" => MxKind::Ssh,
        _ => MxKind::Other(protocol.to_owned()),
    }
}

/// Proxy, start command and port forwardings of a PuTTY session (also of one a SuperPuTTY session names).
fn putty_extras(raw: &PuttyRaw, s: &mut MxSession) {
    s.proxy = match raw.value("ProxyMethod") {
        "" | "0" => String::new(),
        _ => "1".to_owned(),
    };
    s.start_command = raw.value("RemoteCommand").to_owned();
    if !raw.value("PortForwardings").is_empty() {
        s.notes.push(ImportNote::PortForwarding);
    }
}

/// One PuTTY session as the import and the lists see it.
pub(crate) fn putty_session(raw: &PuttyRaw) -> MxSession {
    let (host_user, host) = split_user(raw.value("HostName"));
    let user = host_user.unwrap_or(raw.value("UserName")).to_owned();
    let mut s = MxSession {
        name: raw.name.clone(),
        kind: Some(putty_kind(raw.value("Protocol"))),
        host: host.to_owned(),
        port: raw.value("PortNumber").to_owned(),
        user,
        key: raw.value("PublicKeyFile").to_owned(),
        ..MxSession::default()
    };
    putty_extras(raw, &mut s);
    s
}

/// The PuTTY sessions to show and import: all but "Default Settings", in the order given.
pub fn putty_list(raws: &[PuttyRaw]) -> Vec<ForeignSession> {
    raws.iter()
        .filter(|r| r.name != DEFAULT_SETTINGS)
        .take(MAX_SESSIONS)
        .map(|r| ForeignSession {
            source: ForeignSource::Putty,
            id: format!("{PUTTY_PREFIX}{}", r.name),
            session: putty_session(r),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------
// SuperPuTTY

/// One `SessionData` of `Sessions.XML`. The extra arguments are not kept: only what they hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpSession {
    /// `Folder/Sub/Name`.
    pub id: String,
    /// Name of the session.
    pub name: String,
    /// Host name or address.
    pub host: String,
    /// Port as written in the file (decimal text; may be empty).
    pub port: String,
    /// `SSH`, `RDP`, `Telnet` …
    pub proto: String,
    /// The PuTTY session that gives the other settings.
    pub putty_session: String,
    /// Login user; may be empty.
    pub user: String,
    /// The extra arguments hold `-pw` (a password).
    pub password_arg: bool,
    /// The extra arguments hold something else.
    pub extra_args: bool,
}

/// The words of a command line: split at blanks outside double quotes (the quotes stay).
fn split_args(args: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = None;
    let mut quoted = false;
    for (i, c) in args.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        if c.is_whitespace() && !quoted {
            if let Some(s) = start.take() {
                out.push(&args[s..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(&args[s..]);
    }
    out
}

/// What the extra arguments hold: (a password, anything else). The value after `-pw` counts as the password.
fn look_at_args(args: &str) -> (bool, bool) {
    let mut password = false;
    let mut other = false;
    let mut skip = false;
    for tok in split_args(args) {
        if skip {
            skip = false;
            continue;
        }
        let flag = tok.trim_matches(['"', '\'']).to_ascii_lowercase();
        if flag.starts_with("-pw") {
            password = true;
            // `-pw secret`: the next word is the password (`-pwfile path` likewise names a file).
            skip = true;
        } else {
            other = true;
        }
    }
    (password, other)
}

/// Text of a file that may start with a byte order mark (UTF-8, UTF-16 LE or BE); without one UTF-8, else
/// Windows-1252.
pub(crate) fn decode_xml_bytes(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, true)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, false)
    } else {
        mobaxterm::decode_bytes(bytes)
    }
}

/// Replaces the XML entities (`&amp;`, `&lt;`, `&#228;`, `&#xE4;` …); an unknown one stays as it is.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(end) = after.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = after;
            continue;
        };
        let ent = &after[..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let num = if let Some(h) = ent.strip_prefix("#x").or(ent.strip_prefix("#X")) {
                    u32::from_str_radix(h, 16).ok()
                } else {
                    ent.strip_prefix('#').and_then(|d| d.parse::<u32>().ok())
                };
                num.and_then(char::from_u32)
            }
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A start tag `<name a="1" …>` or `<name …/>` beginning at `text[0]` (`<`): its name, attributes and length.
/// `None`: the tag does not end (broken file).
#[allow(clippy::type_complexity)]
fn start_tag(text: &str) -> Option<(&str, Vec<(&str, String)>, usize)> {
    let b = text.as_bytes();
    let mut i = 1;
    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'/' {
        i += 1;
    }
    let name = &text[1..i];
    let mut attrs = Vec::new();
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        match b.get(i)? {
            b'>' => return Some((name, attrs, i + 1)),
            b'/' => {
                return (b.get(i + 1) == Some(&b'>')).then_some((name, attrs, i + 2));
            }
            _ => {}
        }
        let key_start = i;
        while i < b.len() && b[i] != b'=' && !b[i].is_ascii_whitespace() && b[i] != b'>' {
            i += 1;
        }
        let key = &text[key_start..i];
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if b.get(i)? != &b'=' || key.is_empty() {
            return None;
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = *b.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let value_start = i + 1;
        let len = text[value_start..].find(char::from(quote))?;
        attrs.push((key, unescape(&text[value_start..value_start + len])));
        i = value_start + len + 1;
    }
}

/// The sessions of SuperPuTTY's `Sessions.XML`. A file that is not well-formed where it matters (a tag or a
/// comment that does not end, no closing `ArrayOfSessionData`) gives [`ForeignProblem::Broken`]: nothing of it
/// is used.
pub fn parse_superputty(text: &str) -> Result<Vec<SpSession>, ForeignProblem> {
    let mut out = Vec::new();
    let mut root = false;
    let mut closed = false;
    let mut rest = text;
    while let Some(i) = rest.find('<') {
        rest = &rest[i..];
        if let Some(r) = rest.strip_prefix("<!--") {
            let end = r.find("-->").ok_or(ForeignProblem::Broken)?;
            rest = &r[end + 3..];
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            let end = rest.find('>').ok_or(ForeignProblem::Broken)?;
            rest = &rest[end + 1..];
            continue;
        }
        if let Some(r) = rest.strip_prefix("</") {
            let end = r.find('>').ok_or(ForeignProblem::Broken)?;
            if r[..end].trim() == "ArrayOfSessionData" {
                closed = true;
            }
            rest = &r[end + 1..];
            continue;
        }
        let (name, attrs, len) = start_tag(rest).ok_or(ForeignProblem::Broken)?;
        let self_closing = rest[..len].ends_with("/>");
        rest = &rest[len..];
        match name {
            "ArrayOfSessionData" => {
                root = true;
                closed |= self_closing;
            }
            "SessionData" if root && !closed => {
                if out.len() >= MAX_SESSIONS {
                    continue;
                }
                let get = |k: &str| {
                    attrs
                        .iter()
                        .find(|(n, _)| *n == k)
                        .map(|(_, v)| v.trim().to_owned())
                        .unwrap_or_default()
                };
                let (password_arg, extra_args) = look_at_args(&get("ExtraArgs"));
                let name = get("SessionName");
                let id = get("SessionId");
                out.push(SpSession {
                    id: if id.is_empty() { name.clone() } else { id },
                    name,
                    host: get("Host"),
                    port: get("Port"),
                    proto: get("Proto"),
                    putty_session: get("PuttySession"),
                    user: get("Username"),
                    password_arg,
                    extra_args,
                });
            }
            _ => {}
        }
    }
    match (root, closed) {
        (false, _) => Err(ForeignProblem::NotSessions),
        (true, false) => Err(ForeignProblem::Broken),
        (true, true) => Ok(out),
    }
}

/// The kind of a SuperPuTTY protocol.
fn superputty_kind(proto: &str) -> MxKind {
    match proto.to_ascii_lowercase().as_str() {
        "" | "ssh" => MxKind::Ssh,
        "rdp" => MxKind::Rdp,
        _ => MxKind::Other(proto.to_owned()),
    }
}

/// The SuperPuTTY sessions to show and import. What a session lacks (user, port, key) comes from the PuTTY
/// session it names (else "Default Settings", like SuperPuTTY), as do proxy and start command.
pub fn superputty_list(sessions: &[SpSession], putty: &[PuttyRaw]) -> Vec<ForeignSession> {
    sessions
        .iter()
        .take(MAX_SESSIONS)
        .map(|sp| {
            let wanted = if sp.putty_session.is_empty() {
                DEFAULT_SETTINGS
            } else {
                sp.putty_session.as_str()
            };
            let base = putty.iter().find(|r| r.name.eq_ignore_ascii_case(wanted));
            let kind = superputty_kind(&sp.proto);
            let (host_user, host) = split_user(&sp.host);
            let mut s = MxSession {
                name: if sp.name.is_empty() {
                    host.to_owned()
                } else {
                    sp.name.clone()
                },
                folder: sp
                    .id
                    .split('/')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect(),
                kind: Some(kind.clone()),
                host: host.to_owned(),
                port: sp.port.clone(),
                user: host_user.unwrap_or(&sp.user).to_owned(),
                ..MxSession::default()
            };
            // The last part of the id is the session itself.
            s.folder.pop();
            if let Some(b) = base.filter(|_| kind == MxKind::Ssh) {
                if s.user.is_empty() {
                    s.user = split_user(b.value("HostName"))
                        .0
                        .unwrap_or(b.value("UserName"))
                        .to_owned();
                }
                if s.port.is_empty() || s.port == "0" {
                    s.port = b.value("PortNumber").to_owned();
                }
                s.key = b.value("PublicKeyFile").to_owned();
                putty_extras(b, &mut s);
            }
            if sp.password_arg {
                s.notes.push(ImportNote::PasswordArgument);
            }
            if sp.extra_args {
                s.notes.push(ImportNote::ExtraArguments);
            }
            ForeignSession {
                source: ForeignSource::SuperPutty,
                id: format!("{SUPERPUTTY_PREFIX}{}", sp.id),
                session: s,
            }
        })
        .collect()
}

/// The settings folder SuperPuTTY's own `user.config` names (`SettingsFolder`), if any.
pub(crate) fn superputty_settings_folder(user_config: &str) -> Option<String> {
    let at = user_config.find("name=\"SettingsFolder\"")?;
    let rest = &user_config[at..];
    let end_setting = rest.find("</setting>").unwrap_or(rest.len());
    let rest = &rest[..end_setting];
    let start = rest.find("<value>")? + "<value>".len();
    let end = rest[start..].find("</value>")?;
    let v = unescape(rest[start..start + end].trim());
    (!v.is_empty()).then_some(v)
}

// ---------------------------------------------------------------------------------------------------------
// Reading

/// Reads a file of at most [`MAX_FILE_SIZE`] bytes.
pub(crate) fn read_limited(path: &Path) -> Result<Vec<u8>, ForeignProblem> {
    let size = std::fs::metadata(path)
        .map_err(|e| ForeignProblem::Read(e.to_string()))?
        .len();
    if size > MAX_FILE_SIZE {
        return Err(ForeignProblem::TooLarge(size));
    }
    std::fs::read(path).map_err(|e| ForeignProblem::Read(e.to_string()))
}

/// Reads and parses SuperPuTTY's `Sessions.XML`.
pub(crate) fn read_superputty(file: &Path) -> Result<Vec<SpSession>, ForeignProblem> {
    parse_superputty(&decode_xml_bytes(&read_limited(file)?))
}

/// The `Sessions.XML` of a folder set by the user (or the file itself, if it names one).
pub(crate) fn sessions_file_in(folder: &Path) -> PathBuf {
    let is_xml = folder
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xml"));
    if is_xml {
        folder.to_owned()
    } else {
        folder.join(SESSIONS_FILE)
    }
}

/// SuperPuTTY's own `user.config` files below `local_app_data` (`<company>\SuperPutty*\<version>\user.config`),
/// the newest first. Only two folder levels are listed. Links (symbolic links, junctions) are skipped on every level
/// without following them, so a link to a network share is never touched.
pub(crate) fn superputty_user_configs(local_app_data: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for company in real_dirs(local_app_data, 5_000) {
        for app in real_dirs(&company, 5_000) {
            let name = app
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if !name.starts_with("superputty") {
                continue;
            }
            for v in real_dirs(&app, 100) {
                let f = v.join("user.config");
                // `symlink_metadata` does not follow a link; only a plain file counts.
                if let Ok(meta) = std::fs::symlink_metadata(&f)
                    && meta.file_type().is_file()
                {
                    let t = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    found.push((t, f));
                }
            }
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, p)| p).collect()
}

/// The folders in `dir` (at most `limit` entries looked at) that are no links: `DirEntry::file_type` describes the
/// entry itself (a symbolic link or junction is a link there, never a folder), so no link is followed.
fn real_dirs(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .take(limit)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink()))
        .map(|e| e.path())
        .collect()
}

/// Reads PuTTY's sessions (or those of [`SESSIONS_ENV`]); `None`: PuTTY has none stored here.
pub(crate) fn read_putty() -> Option<Vec<PuttyRaw>> {
    let over = std::env::var(SESSIONS_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty());
    #[cfg(windows)]
    {
        read_putty_key(over.as_deref().unwrap_or(PUTTY_SESSIONS_KEY))
    }
    #[cfg(unix)]
    {
        let dir = match over {
            Some(d) => PathBuf::from(d),
            None => PathBuf::from(std::env::var_os("HOME")?)
                .join(".putty")
                .join("sessions"),
        };
        read_putty_dir(&dir)
    }
}

/// The sessions below registry key `path` of `HKEY_CURRENT_USER` (only [`PUTTY_VALUES`]).
#[cfg(windows)]
pub(crate) fn read_putty_key(path: &str) -> Option<Vec<PuttyRaw>> {
    let key = crate::registry::Key::open_current_user(path)?;
    let mut out = Vec::new();
    for sub in key.subkeys().into_iter().take(MAX_SESSIONS + 1) {
        let mut values = PuttyValues::new();
        for name in PUTTY_VALUES {
            let v = key
                .string(&sub, name)
                .or_else(|| key.dword(&sub, name).map(|n| n.to_string()));
            if let Some(v) = v {
                values.insert(name.to_owned(), v);
            }
        }
        out.push(PuttyRaw {
            name: decode_session_name(&sub),
            values,
        });
    }
    Some(out)
}

/// The sessions of PuTTY's folder on Unix (one file per session, at most 1 MiB each).
#[cfg(any(unix, test))]
pub(crate) fn read_putty_dir(dir: &Path) -> Option<Vec<PuttyRaw>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut out = Vec::new();
    for e in entries.flatten().take(MAX_SESSIONS + 1) {
        let path = e.path();
        if !path.is_file() || std::fs::metadata(&path).map_or(true, |m| m.len() > 1024 * 1024) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        out.push(PuttyRaw {
            name: decode_session_name(&e.file_name().to_string_lossy()),
            values: parse_putty_file(&mobaxterm::decode_bytes(&bytes)),
        });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    Some(out)
}

/// Where SuperPuTTY's sessions are looked for.
#[derive(Debug, Clone, Default)]
pub struct SuperPuttyPlaces {
    /// `window.superputty_folder` (empty: find it).
    pub setting: String,
    /// `%LOCALAPPDATA%` (SuperPuTTY's `user.config`).
    pub local_app_data: Option<PathBuf>,
    /// The user's documents folder.
    pub documents: Option<PathBuf>,
}

/// The `Sessions.XML` to read: the folder of the setting (also on a network share: the user chose it), else
/// the one SuperPuTTY's `user.config` names, else `Documents\SuperPuTTY`. A folder that was not set by the user
/// and is on another computer (`network`) is never touched. `None`: there is none.
pub(crate) fn find_superputty(
    places: &SuperPuttyPlaces,
    network: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let set = places.setting.trim();
    if !set.is_empty() {
        let f = sessions_file_in(Path::new(set));
        return f.is_file().then_some(f);
    }
    let local = |p: &Path| p.is_absolute() && !network(p);
    if let Some(lad) = places.local_app_data.as_deref().filter(|p| local(p)) {
        for cfg in superputty_user_configs(lad).into_iter().take(3) {
            let Ok(bytes) = read_limited(&cfg) else {
                continue;
            };
            if let Some(folder) = superputty_settings_folder(&decode_xml_bytes(&bytes)) {
                let folder = PathBuf::from(folder);
                if local(&folder) {
                    let f = sessions_file_in(&folder);
                    if f.is_file() {
                        return Some(f);
                    }
                }
            }
        }
    }
    let docs = places.documents.as_deref().filter(|p| local(p))?;
    let f = docs.join("SuperPuTTY").join(SESSIONS_FILE);
    f.is_file().then_some(f)
}

/// Reads everything: PuTTY's sessions, then SuperPuTTY's (see [`find_superputty`]). Run it on a thread of its
/// own; it touches the registry and local files only (network folders only if the user set one).
pub fn load(places: &SuperPuttyPlaces, network: &dyn Fn(&Path) -> bool) -> ForeignSessions {
    let raws = read_putty();
    let mut out = ForeignSessions {
        putty_found: raws.is_some(),
        ..ForeignSessions::default()
    };
    let raws = raws.unwrap_or_default();
    out.putty = putty_list(&raws);
    if let Some(file) = find_superputty(places, network) {
        match read_superputty(&file) {
            Ok(list) => out.superputty = superputty_list(&list, &raws),
            Err(e) => out.superputty_problem = Some(e),
        }
        out.superputty_file = Some(file);
    }
    out
}

#[cfg(test)]
#[path = "putty_tests.rs"]
mod tests;
