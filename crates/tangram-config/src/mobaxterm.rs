//! Import of SSH and RDP sessions from MobaXterm: a session export (`.mxtsessions`) or the `MobaXterm.ini` of
//! the Windows version. No UI and no I/O here: the caller reads the file the user chose and passes its bytes.
//!
//! The format is not documented by its maker; what is known is kept in one place ([`fields`]) so it can be
//! checked against a real export. Only the sections `[Bookmarks]` and `[Bookmarks_N]` are read; every other
//! section (passwords, credentials, settings) is skipped without looking at its lines. Nothing from the file is
//! run and no password is read: the session fields that are used are listed in [`fields`].
//!
//! A session line is `name=` followed by `#`-separated parts: a flag, the icon number, the first group of
//! settings (`%`-separated, its field 0 is the session type), the terminal settings, the start mode, the comment
//! and the tab color. Older versions have fewer fields; a missing field is empty.

use std::path::Path;

use tangram_i18n::Text;
use tangram_i18n::t::import as m;

use crate::own::{OwnRdp, OwnSsh};

/// Positions in the file, all in one place: they come from an unofficial description and are still to be checked
/// against a real export.
pub(crate) mod fields {
    /// Parts of a session value, separated by `#`.
    pub mod part {
        /// The first group of settings (`%`-separated); part 0 is a flag, part 1 the icon number.
        pub const SETTINGS: usize = 2;
    }
    /// Field 0 of the first group: the session type.
    pub const TYPE: usize = 0;
    /// Session type SSH.
    pub const TYPE_SSH: &str = "0";
    /// Session type RDP.
    pub const TYPE_RDP: &str = "4";
    /// Separator of several SSH gateways (and their ports, users and keys) inside one field.
    pub const LIST_SEPARATOR: &str = "__PIPE__";

    /// Fields of the first group of an SSH session.
    pub mod ssh {
        pub const HOST: usize = 1;
        pub const PORT: usize = 2;
        pub const USER: usize = 3;
        pub const START_COMMAND: usize = 7;
        pub const GATEWAY_HOST: usize = 8;
        pub const GATEWAY_PORT: usize = 9;
        pub const GATEWAY_USER: usize = 10;
        pub const KEY: usize = 14;
        pub const GATEWAY_KEY: usize = 15;
        /// `0` or empty: no proxy.
        pub const PROXY_TYPE: usize = 19;
        pub const DEFAULT_PORT: u16 = 22;
    }

    /// Fields of the first group of an RDP session.
    pub mod rdp {
        pub const HOST: usize = 1;
        pub const PORT: usize = 2;
        pub const USER: usize = 3;
        pub const START_COMMAND: usize = 12;
        pub const SSH_GATEWAY_HOST: usize = 13;
        pub const SSH_GATEWAY_PORT: usize = 14;
        pub const SSH_GATEWAY_USER: usize = 15;
        pub const SSH_GATEWAY_KEY: usize = 18;
        pub const RDP_GATEWAY: usize = 20;
        /// Expert settings (version 24.2 and later), `,`-separated.
        pub const EXPERT: usize = 31;
        /// In the expert settings: gateway use (`0` never, `1` detect, `2` always).
        pub const EXPERT_GATEWAY_USE: usize = 1;
        /// In the expert settings: the gateway server.
        pub const EXPERT_GATEWAY_SERVER: usize = 2;
        pub const DEFAULT_PORT: u16 = 3389;
    }
}

/// The largest file the import reads (a session export is a few hundred KiB at most).
pub const MAX_FILE_SIZE: u64 = 32 * 1024 * 1024;

/// Replacements MobaXterm writes for characters that mean something in its format.
const TOKENS: [(&str, &str); 5] = [
    ("__PTVIRG__", ";"),
    ("__DBLQUO__", "\""),
    ("__PIPE__", "|"),
    ("__DIEZE__", "#"),
    ("__PERCENT__", "%"),
];

/// Stands for the drive letter MobaXterm runs from (in file paths).
const CURRENT_DRIVE: &str = "_CurrentDrive_";

/// The kind of a session in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MxKind {
    /// An SSH session.
    Ssh,
    /// An RDP session.
    Rdp,
    /// Another session type (its number in the file).
    Other(String),
}

/// One gateway (jump host) of a session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MxGateway {
    /// Host name or address of the gateway.
    pub host: String,
    /// Port as written in the file (decimal text; may be empty).
    pub port: String,
    /// Login user on the gateway; may be empty.
    pub user: String,
}

/// One session as read from the file: only the fields the import uses, decoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MxSession {
    /// Name of the session (the key of its line).
    pub name: String,
    /// The folder (`SubRep`) split at `\`; empty: the top folder.
    pub folder: Vec<String>,
    /// `None`: the line could not be read as a session.
    pub kind: Option<MxKind>,
    /// Host name or address of the server.
    pub host: String,
    /// Port as written in the file (decimal text; may be empty).
    pub port: String,
    /// Login user; may be empty.
    pub user: String,
    /// Command run after login instead of the shell; may be empty.
    pub start_command: String,
    /// SSH gateways in connection order (SSH: jump hosts; RDP: an SSH tunnel).
    pub gateways: Vec<MxGateway>,
    /// A gateway has a key of its own.
    pub gateway_key: bool,
    /// Private key file (SSH).
    pub key: String,
    /// Proxy type (SSH); `0` or empty: none.
    pub proxy: String,
    /// RDP gateway host (field 20, or the server of the expert settings).
    pub rdp_gateway: String,
    /// The expert settings switch the RDP gateway on (detect or always).
    pub rdp_gateway_used: bool,
    /// A path used `_CurrentDrive_`; it was replaced by this drive letter.
    pub drive_assumed: Option<String>,
    /// Notes the reader of another format adds (PuTTY, SuperPuTTY, `crate::putty`); empty for MobaXterm.
    pub notes: Vec<ImportNote>,
}

/// The content of an import file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MxFile {
    /// The sessions in the order of the file.
    pub sessions: Vec<MxSession>,
}

/// Decodes the bytes of the file: UTF-8 (with or without BOM) if they are valid UTF-8, else Windows-1252 (the
/// encoding MobaXterm writes).
pub fn decode_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| cp1252(b)).collect(),
    }
}

/// One byte of Windows-1252 as a character (the five unused bytes become U+FFFD).
fn cp1252(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20AC, 0xFFFD, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0xFFFD, 0x017D, 0xFFFD, 0xFFFD, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
        0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0xFFFD, 0x017E, 0x0178,
    ];
    match b {
        0x80..=0x9F => char::from_u32(u32::from(HIGH[usize::from(b - 0x80)])).unwrap_or('\u{FFFD}'),
        _ => char::from(b),
    }
}

/// Replaces MobaXterm's tokens; `_CurrentDrive_` becomes `drive` (and is reported in `assumed`).
fn decode(s: &str, drive: &str, assumed: &mut Option<String>) -> String {
    let mut out = s.to_owned();
    if out.contains(CURRENT_DRIVE) {
        out = out.replace(CURRENT_DRIVE, drive);
        *assumed = Some(drive.to_owned());
    }
    for (token, ch) in TOKENS {
        if out.contains(token) {
            out = out.replace(token, ch);
        }
    }
    out.trim().to_owned()
}

/// The drive letter to put in for `_CurrentDrive_`: the drive of the imported file (a portable MobaXterm runs
/// from there), else `C`.
pub fn drive_of(path: &Path) -> String {
    let s = path.to_string_lossy();
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(c), Some(':')) if c.is_ascii_alphabetic() => c.to_ascii_uppercase().to_string(),
        _ => "C".to_owned(),
    }
}

/// Whether `[name]` is a section with sessions.
fn is_bookmarks(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "bookmarks"
        || lower
            .strip_prefix("bookmarks_")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Reads the sessions of a `.mxtsessions` or `MobaXterm.ini`. Never fails: lines that cannot be read become
/// sessions without a kind, other sections are skipped. `drive` replaces `_CurrentDrive_` (see [`drive_of`]).
pub fn parse(text: &str, drive: &str) -> MxFile {
    let mut out = MxFile::default();
    let mut in_bookmarks = false;
    let mut folder: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim_start_matches('\u{feff}');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        if let Some(name) = trimmed.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            in_bookmarks = is_bookmarks(name);
            folder.clear();
            continue;
        }
        if !in_bookmarks {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.eq_ignore_ascii_case("SubRep") {
            let mut unused = None;
            folder = decode(value, drive, &mut unused)
                .split('\\')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            continue;
        }
        if key.eq_ignore_ascii_case("ImgNum") || value.trim().is_empty() {
            continue;
        }
        out.sessions.push(session(key, value, &folder, drive));
    }
    out
}

/// One session line.
fn session(key: &str, value: &str, folder: &[String], drive: &str) -> MxSession {
    use fields::{rdp, ssh};
    let mut assumed = None;
    let mut s = MxSession {
        name: decode(key, drive, &mut assumed),
        folder: folder.to_vec(),
        ..MxSession::default()
    };
    let parts: Vec<&str> = value.split('#').collect();
    let Some(settings) = parts.get(fields::part::SETTINGS) else {
        return s;
    };
    let group: Vec<&str> = settings.split('%').collect();
    let raw = |i: usize| group.get(i).copied().unwrap_or_default();
    let mut field = |i: usize| decode(raw(i), drive, &mut assumed);
    let kind = field(fields::TYPE);
    s.kind = match kind.as_str() {
        "" => None,
        fields::TYPE_SSH => Some(MxKind::Ssh),
        fields::TYPE_RDP => Some(MxKind::Rdp),
        other => Some(MxKind::Other(other.to_owned())),
    };
    match s.kind {
        Some(MxKind::Ssh) => {
            s.host = field(ssh::HOST);
            s.port = field(ssh::PORT);
            s.user = field(ssh::USER);
            s.start_command = field(ssh::START_COMMAND);
            s.key = field(ssh::KEY);
            s.proxy = field(ssh::PROXY_TYPE);
            s.gateway_key = !field(ssh::GATEWAY_KEY).replace('|', "").is_empty();
            s.gateways = gateways(
                [
                    raw(ssh::GATEWAY_HOST),
                    raw(ssh::GATEWAY_PORT),
                    raw(ssh::GATEWAY_USER),
                ],
                drive,
            );
        }
        Some(MxKind::Rdp) => {
            s.host = field(rdp::HOST);
            s.port = field(rdp::PORT);
            s.user = field(rdp::USER);
            s.start_command = field(rdp::START_COMMAND);
            s.gateway_key = !field(rdp::SSH_GATEWAY_KEY).replace('|', "").is_empty();
            s.rdp_gateway = field(rdp::RDP_GATEWAY);
            let expert = field(rdp::EXPERT);
            let sub: Vec<&str> = expert.split(',').map(str::trim).collect();
            let used = sub
                .get(rdp::EXPERT_GATEWAY_USE)
                .copied()
                .unwrap_or_default();
            s.rdp_gateway_used = matches!(used, "1" | "2");
            if let Some(server) = sub
                .get(rdp::EXPERT_GATEWAY_SERVER)
                .filter(|v| !v.is_empty())
                && s.rdp_gateway.is_empty()
            {
                s.rdp_gateway = (*server).to_owned();
            }
            s.gateways = gateways(
                [
                    raw(rdp::SSH_GATEWAY_HOST),
                    raw(rdp::SSH_GATEWAY_PORT),
                    raw(rdp::SSH_GATEWAY_USER),
                ],
                drive,
            );
        }
        Some(MxKind::Other(_)) | None => {}
    }
    s.drive_assumed = assumed;
    s
}

/// The gateways of the host, port and user lists (`__PIPE__`-separated, matched by position).
fn gateways(lists: [&str; 3], drive: &str) -> Vec<MxGateway> {
    let split = |s: &str| -> Vec<String> {
        s.split(fields::LIST_SEPARATOR)
            .map(|p| decode(p, drive, &mut None))
            .collect()
    };
    let [hosts, ports, users] = lists.map(split);
    hosts
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.is_empty())
        .map(|(i, h)| MxGateway {
            host: h.clone(),
            port: ports.get(i).cloned().unwrap_or_default(),
            user: users.get(i).cloned().unwrap_or_default(),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------
// Planning: what becomes of each session.

/// A connection that exists already (own entry or a host of `~/.ssh/config`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingTarget {
    /// Name of the connection.
    pub name: String,
    /// `true` RDP, `false` SSH.
    pub rdp: bool,
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// `None`: not set (matches every user).
    pub user: Option<String>,
}

/// Something about a session the import does not take over, or had to assume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportNote {
    /// The name is taken by a connection with another target: the session gets this name.
    Renamed(String),
    /// RDP gateway (not supported).
    RdpGateway(String),
    /// RDP through an SSH tunnel (not supported).
    RdpSshTunnel,
    /// A proxy (SSH).
    Proxy,
    /// A gateway has a key of its own.
    GatewayKey,
    /// A command run after signing in.
    StartCommand,
    /// The key file does not exist (here).
    KeyMissing(String),
    /// The key file is on another computer (network share or drive): it was not looked at.
    KeyNetwork(String),
    /// The key path is not an absolute local path: it was not looked at.
    KeyUnchecked(String),
    /// `_CurrentDrive_` in a path was taken as this drive.
    DriveAssumed(String),
    /// The RDP user name was `DOMAIN\name`: split into domain and user.
    DomainSplit(String),
    /// A password in the extra arguments (SuperPuTTY `-pw`): never taken over, never shown.
    PasswordArgument,
    /// Extra command line arguments (SuperPuTTY): not taken over, never run.
    ExtraArguments,
    /// Port forwardings (PuTTY).
    PortForwarding,
}

impl ImportNote {
    /// Explanation for the user.
    pub fn text(&self) -> Text {
        match self {
            Self::Renamed(n) => m::note_renamed(Text::data(n.clone())),
            Self::RdpGateway(h) if h.is_empty() => m::note_rdp_gateway_on(),
            Self::RdpGateway(h) => m::note_rdp_gateway(Text::data(h.clone())),
            Self::RdpSshTunnel => m::note_rdp_ssh_tunnel(),
            Self::Proxy => m::note_proxy(),
            Self::GatewayKey => m::note_gateway_key(),
            Self::StartCommand => m::note_start_command(),
            Self::KeyMissing(p) => m::note_key_missing(Text::data(p.clone())),
            Self::KeyNetwork(p) => m::note_key_network(Text::data(p.clone())),
            Self::KeyUnchecked(p) => m::note_key_unchecked(Text::data(p.clone())),
            Self::DriveAssumed(d) => m::note_drive(Text::data(d.clone())),
            Self::DomainSplit(d) => m::note_domain(Text::data(d.clone())),
            Self::PasswordArgument => tangram_i18n::t::putty::note_password_argument(),
            Self::ExtraArguments => tangram_i18n::t::putty::note_extra_arguments(),
            Self::PortForwarding => tangram_i18n::t::putty::note_port_forwarding(),
        }
    }
}

/// What the caller found out about a key file (the import itself never touches files).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    /// The file exists.
    Present,
    /// The file does not exist.
    Missing,
    /// On another computer: not looked at, so that showing the preview never opens a network connection.
    Network,
    /// Not an absolute local path: not looked at.
    NotChecked,
}

/// The key files the sessions name (PuTTY `.ppk` files too): what the caller checks before [`plan`].
pub fn key_paths(file: &MxFile) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in &file.sessions {
        if s.kind == Some(MxKind::Ssh) && !s.key.is_empty() && !out.contains(&s.key) {
            out.push(s.key.clone());
        }
    }
    out
}

/// Why a session cannot be taken over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unusable {
    /// The line is not a session the import understands.
    Unreadable,
    /// Another session type (its number in the file).
    OtherType(String),
    /// The session has no host.
    NoHost,
    /// The host has spaces or control characters.
    BadHost(String),
    /// The port is not a valid port number; the text is what the file has.
    BadPort(String),
}

impl Unusable {
    /// Explanation for the user.
    pub fn text(&self) -> Text {
        match self {
            Self::Unreadable => m::why_unreadable(),
            Self::OtherType(k) => m::why_other_type(Text::data(k.clone())),
            Self::NoHost => m::why_no_host(),
            Self::BadHost(h) => m::why_bad_host(Text::data(h.clone())),
            Self::BadPort(p) => m::why_bad_port(Text::data(p.clone())),
        }
    }
}

/// What the preview says about a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportStatus {
    /// There is no such connection yet.
    New,
    /// A connection with the same target exists (its name).
    Exists(String),
    /// New, with notes.
    WithNotes,
    /// The session cannot be taken over; see [`Unusable`].
    Unusable(Unusable),
}

/// The entry a session becomes.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportEntry {
    /// An SSH connection.
    Ssh(OwnSsh),
    /// An RDP connection.
    Rdp(OwnRdp),
}

impl ImportEntry {
    /// Name of the connection.
    pub fn name(&self) -> &str {
        match self {
            Self::Ssh(e) => &e.name,
            Self::Rdp(e) => &e.name,
        }
    }

    /// Whether it is an RDP connection.
    pub fn is_rdp(&self) -> bool {
        matches!(self, Self::Rdp(_))
    }
}

/// One line of the preview.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportItem {
    /// The name in MobaXterm.
    pub source_name: String,
    /// The folder in MobaXterm (`A\B`); empty: the top folder.
    pub folder: String,
    /// What is written when the line is checked; `None`: cannot be taken over.
    pub entry: Option<ImportEntry>,
    /// What becomes of the session.
    pub status: ImportStatus,
    /// Things the user should know about this line.
    pub notes: Vec<ImportNote>,
}

impl ImportItem {
    /// Whether the line can be checked.
    pub fn selectable(&self) -> bool {
        self.entry.is_some()
    }

    /// Checked when the preview opens: new sessions (with or without notes).
    pub fn checked_by_default(&self) -> bool {
        matches!(self.status, ImportStatus::New | ImportStatus::WithNotes)
    }

    /// `user@host:port` for the preview (empty if there is no host).
    pub fn target(&self) -> String {
        match &self.entry {
            Some(ImportEntry::Ssh(e)) => target_text(
                e.user.as_deref(),
                e.host.as_deref().unwrap_or_default(),
                e.port,
            ),
            Some(ImportEntry::Rdp(e)) => {
                let user = e.user.as_deref().map(|u| match &e.domain {
                    Some(d) => format!("{d}\\{u}"),
                    None => u.to_owned(),
                });
                target_text(
                    user.as_deref(),
                    e.host.as_deref().unwrap_or_default(),
                    e.port,
                )
            }
            None => String::new(),
        }
    }
}

fn target_text(user: Option<&str>, host: &str, port: Option<u16>) -> String {
    let mut s = String::new();
    if let Some(u) = user {
        s.push_str(u);
        s.push('@');
    }
    if host.contains(':') && port.is_some() {
        s.push_str(&format!("[{host}]"));
    } else {
        s.push_str(host);
    }
    if let Some(p) = port {
        s.push_str(&format!(":{p}"));
    }
    s
}

/// The tag of a MobaXterm folder: its path joined with `/`; spaces and commas (which separate tags) become `-`.
pub(crate) fn folder_tag(folder: &[String]) -> Option<String> {
    let tag: String = folder
        .join("/")
        .chars()
        .map(|c| {
            if c.is_whitespace() || c == ',' {
                '-'
            } else {
                c
            }
        })
        .collect();
    let tag = tag.trim_start_matches('#').to_owned();
    (!tag.is_empty()).then_some(tag)
}

fn port_of(text: &str, default: u16) -> Result<Option<u16>, Unusable> {
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<u16>() {
        Ok(0) | Err(_) => Err(Unusable::BadPort(text.to_owned())),
        Ok(p) if p == default => Ok(None),
        Ok(p) => Ok(Some(p)),
    }
}

fn bad_host(h: &str) -> bool {
    h.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn opt(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

/// `ProxyJump` text of the gateways: `user@host:port` joined by `,` (the default port left out).
fn proxy_jump(gateways: &[MxGateway]) -> Option<String> {
    let list: Vec<String> = gateways
        .iter()
        .map(|g| {
            let port = g
                .port
                .parse::<u16>()
                .ok()
                .filter(|p| *p != fields::ssh::DEFAULT_PORT && *p != 0);
            target_text(opt(&g.user).as_deref(), &g.host, port)
        })
        .collect();
    (!list.is_empty()).then(|| list.join(","))
}

/// The entry and notes of one session before names are made unique.
fn map_session(
    s: &MxSession,
    key_state: &dyn Fn(&str) -> KeyState,
) -> Result<(ImportEntry, Vec<ImportNote>), Unusable> {
    let mut notes = Vec::new();
    let rdp = match &s.kind {
        None => return Err(Unusable::Unreadable),
        Some(MxKind::Other(k)) => return Err(Unusable::OtherType(k.clone())),
        Some(MxKind::Ssh) => false,
        Some(MxKind::Rdp) => true,
    };
    if s.host.is_empty() {
        return Err(Unusable::NoHost);
    }
    if bad_host(&s.host) {
        return Err(Unusable::BadHost(s.host.clone()));
    }
    let name = if s.name.is_empty() {
        s.host.clone()
    } else {
        s.name.clone()
    };
    let tags: Vec<String> = folder_tag(&s.folder).into_iter().collect();
    if !s.start_command.is_empty() {
        notes.push(ImportNote::StartCommand);
    }
    if s.gateway_key {
        notes.push(ImportNote::GatewayKey);
    }
    let entry = if rdp {
        let port = port_of(&s.port, fields::rdp::DEFAULT_PORT)?;
        if s.rdp_gateway_used || !s.rdp_gateway.is_empty() {
            notes.push(ImportNote::RdpGateway(s.rdp_gateway.clone()));
        }
        if !s.gateways.is_empty() {
            notes.push(ImportNote::RdpSshTunnel);
        }
        let (domain, user) = match s.user.split_once('\\') {
            Some((d, u)) if !d.trim().is_empty() => {
                notes.push(ImportNote::DomainSplit(d.trim().to_owned()));
                (opt(d.trim()), opt(u.trim()))
            }
            Some((_, u)) => (None, opt(u.trim())),
            None => (None, opt(&s.user)),
        };
        ImportEntry::Rdp(OwnRdp {
            name,
            host: Some(s.host.clone()),
            port,
            user,
            domain,
            tags,
            ..OwnRdp::default()
        })
    } else {
        let port = port_of(&s.port, fields::ssh::DEFAULT_PORT)?;
        if !matches!(s.proxy.as_str(), "" | "0") {
            notes.push(ImportNote::Proxy);
        }
        let mut identity_file = None;
        if !s.key.is_empty() {
            // PuTTY keys (`.ppk`) are read like the others.
            match key_state(&s.key) {
                KeyState::Present => {}
                KeyState::Missing => notes.push(ImportNote::KeyMissing(s.key.clone())),
                KeyState::Network => notes.push(ImportNote::KeyNetwork(s.key.clone())),
                KeyState::NotChecked => notes.push(ImportNote::KeyUnchecked(s.key.clone())),
            }
            identity_file = Some(s.key.clone());
        }
        ImportEntry::Ssh(OwnSsh {
            name,
            host: Some(s.host.clone()),
            user: opt(&s.user),
            port,
            identity_file,
            proxy_jump: proxy_jump(&s.gateways),
            tags,
            ..OwnSsh::default()
        })
    };
    notes.extend(s.notes.iter().cloned());
    // An assumption about a path matters less than what is left out: last.
    if let Some(d) = &s.drive_assumed {
        notes.push(ImportNote::DriveAssumed(d.clone()));
    }
    Ok((entry, notes))
}

/// The entry session `s` becomes (without notes, without looking at its key file); `None`: it cannot be taken over.
pub(crate) fn session_entry(s: &MxSession) -> Option<ImportEntry> {
    map_session(s, &|_| KeyState::Present).ok().map(|(e, _)| e)
}

/// Whether `entry` points where `e` points (kind, host ignoring case, port; the user only if both have one).
pub(crate) fn same_target(entry: &ImportEntry, e: &ExistingTarget) -> bool {
    let (rdp, host, port, user) = match entry {
        ImportEntry::Ssh(s) => (
            false,
            s.host.as_deref().unwrap_or_default(),
            s.port.unwrap_or(fields::ssh::DEFAULT_PORT),
            s.user.as_deref(),
        ),
        ImportEntry::Rdp(r) => (
            true,
            r.host.as_deref().unwrap_or_default(),
            r.port.unwrap_or(fields::rdp::DEFAULT_PORT),
            r.user.as_deref(),
        ),
    };
    rdp == e.rdp
        && host.eq_ignore_ascii_case(&e.host)
        && port == e.port
        && match (user, e.user.as_deref()) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => true,
        }
}

fn set_name(entry: &mut ImportEntry, name: String) {
    match entry {
        ImportEntry::Ssh(e) => e.name = name,
        ImportEntry::Rdp(e) => e.name = name,
    }
}

/// What becomes of each session: status, notes and the entry (with a name that is free: names of existing
/// connections and of the sessions before it are taken; a taken name gets ` (2)`, ` (3)` …). `key_state`
/// says what the caller found out about each key file (see [`key_paths`]); no I/O here.
pub fn plan(
    file: &MxFile,
    existing: &[ExistingTarget],
    key_state: &dyn Fn(&str) -> KeyState,
) -> Vec<ImportItem> {
    let mut taken: Vec<String> = existing.iter().map(|e| e.name.to_lowercase()).collect();
    let mut out = Vec::with_capacity(file.sessions.len());
    for s in &file.sessions {
        let folder = s.folder.join("\\");
        match map_session(s, key_state) {
            Err(why) => out.push(ImportItem {
                source_name: s.name.clone(),
                folder,
                entry: None,
                status: ImportStatus::Unusable(why),
                notes: Vec::new(),
            }),
            Ok((mut entry, mut notes)) => {
                let exists = existing
                    .iter()
                    .find(|e| same_target(&entry, e))
                    .map(|e| e.name.clone());
                let base = entry.name().to_owned();
                let mut name = base.clone();
                let mut i = 2;
                while taken.contains(&name.to_lowercase()) {
                    name = format!("{base} ({i})");
                    i += 1;
                }
                taken.push(name.to_lowercase());
                if name != base && exists.is_none() {
                    notes.insert(0, ImportNote::Renamed(name.clone()));
                }
                set_name(&mut entry, name);
                let status = match exists {
                    Some(n) => ImportStatus::Exists(n),
                    None if notes.is_empty() => ImportStatus::New,
                    None => ImportStatus::WithNotes,
                };
                out.push(ImportItem {
                    source_name: s.name.clone(),
                    folder,
                    entry: Some(entry),
                    status,
                    notes,
                });
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "mobaxterm_tests.rs"]
mod tests;
