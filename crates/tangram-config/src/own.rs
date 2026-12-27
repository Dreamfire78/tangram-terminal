//! `connections.toml`: own SSH connections, per-host overrides of `~/.ssh/config` and (for later)
//! RDP connections. Read strictly, written atomically.
//!
//! Changes made by the app (`upsert_*`, `remove_*`, `remember_target`) are applied to the lossless
//! `toml_edit` document, so comments and the order of the user's entries are kept.

use std::path::Path;

use serde::Deserialize;
use tangram_i18n::Text;
use tangram_i18n::t::{config_example as x, config_issue as m, config_schema as s};
use toml_edit::{DocumentMut, Item, Table, Value};

use crate::edit::{append_array_table, parse_doc, same_eol, save_error, set_field, write_atomic};
use crate::error::{ConfigIssue, line_col, read_error, read_file};
use crate::paths::Paths;
use crate::resolve::{RdpTarget, ResolveError, parse_target};
use crate::settings::{push_comment, strip_bom};

/// An own SSH connection (`[[ssh]]`). Fields that are set override the `~/.ssh/config` host of
/// the same `name`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OwnSsh {
    /// Alias; also the name shown in the connection list.
    pub name: String,
    /// Host name or address (`HostName`).
    pub host: Option<String>,
    /// Login user; not set = the one of `~/.ssh/config`, else the local user name.
    pub user: Option<String>,
    /// TCP port; not set = the one of `~/.ssh/config`, else 22.
    pub port: Option<u16>,
    /// Path of the private key file.
    pub identity_file: Option<String>,
    /// `ProxyJump` syntax: `jump1,user@jump2:2222`.
    pub proxy_jump: Option<String>,
    /// Command run after signing in instead of the login shell (an exec request with a terminal, like
    /// `ssh -t host cmd`); not set = the login shell.
    pub shell: Option<String>,
    /// Commands to run after login (kept for later use).
    pub init_script: Option<String>,
    /// Font of the terminal of this connection; not set = as in the settings.
    pub font_family: Option<String>,
    /// Font size of the terminal of this connection; not set = as in the settings.
    pub font_size: Option<f64>,
    /// Name of the colour scheme of this connection; not set = as in the settings.
    pub theme: Option<String>,
    /// Durable sessions: not set = ask at every new SSH shell whether it runs as a
    /// durable session (when the helper can run one), `true` = always durable, `false` = always normal shells.
    pub durable: Option<bool>,
    /// When a durable session nobody is attached to ends on the target; not set = never.
    pub durable_orphan: Option<DurableOrphan>,
    /// Remote helper: `true` = the user agreed (install/update allowed), `false` = never for this
    /// host ("Nie für diesen Rechner"), not set = ask when connecting.
    pub helper: Option<bool>,
    /// How a different helper version is handled after consent; not set = `auto`.
    pub helper_update: Option<HelperUpdate>,
    /// Name of a stored secret holding the login password.
    pub password_secret: Option<String>,
    /// Name of a stored secret holding the passphrase of the key.
    pub passphrase_secret: Option<String>,
    /// Ignore `~/.ssh/config` completely for this connection.
    pub ignore_ssh_config: bool,
    /// Tags in the connections block (`tags = ["customerA", "prod"]`); empty = none. For a host of
    /// `~/.ssh/config` this is a deviation like the other fields (the file itself is never changed).
    pub tags: Vec<String>,
    /// The group of older versions: ignored, but kept when the entry is written again (so an older version
    /// still sees its groups).
    pub group: Option<String>,
    /// Where new blocks of this connection open; not set = as in the settings.
    pub open_in_tab: Option<OpenInTab>,
}

/// `durable_orphan` of an SSH connection: how long a detached durable session lives on the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum DurableOrphan {
    /// Such a session is never ended automatically (the default).
    #[default]
    #[serde(rename = "never")]
    Never,
    /// One day.
    #[serde(rename = "1d")]
    Day,
    /// Seven days.
    #[serde(rename = "7d")]
    Week,
    /// Thirty days.
    #[serde(rename = "30d")]
    Month,
}

impl DurableOrphan {
    /// The value as written in `connections.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            DurableOrphan::Never => "never",
            DurableOrphan::Day => "1d",
            DurableOrphan::Week => "7d",
            DurableOrphan::Month => "30d",
        }
    }

    /// Seconds for the daemon; `None`: never.
    pub fn seconds(self) -> Option<u64> {
        match self {
            DurableOrphan::Never => None,
            DurableOrphan::Day => Some(86_400),
            DurableOrphan::Week => Some(7 * 86_400),
            DurableOrphan::Month => Some(30 * 86_400),
        }
    }
}

/// `helper_update` of an SSH connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HelperUpdate {
    /// Replace a different helper version automatically once the user agreed (default).
    Auto,
    /// Ask every time.
    Ask,
}

impl HelperUpdate {
    /// The value as written in `connections.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            HelperUpdate::Auto => "auto",
            HelperUpdate::Ask => "ask",
        }
    }
}

/// `open_in_tab` of a connection: where new blocks of this connection open, overriding
/// `window.new_blocks_in_tabs` for this connection (both ways). Not set: as in the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenInTab {
    /// In a tab of this connection.
    Tab,
    /// Next to the active block.
    Beside,
}

impl OpenInTab {
    /// The value as written in `connections.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            OpenInTab::Tab => "tab",
            OpenInTab::Beside => "beside",
        }
    }

    /// Whether blocks of a connection open in tabs: its own setting, else the global one.
    pub fn effective(own: Option<OpenInTab>, global: bool) -> bool {
        own.map_or(global, |o| o == OpenInTab::Tab)
    }
}

/// An RDP connection (`[[rdp]]`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OwnRdp {
    /// Name shown in the connection list; also the key of the connection.
    pub name: String,
    /// Host name or address of the server.
    pub host: Option<String>,
    /// TCP port; not set = 3389.
    pub port: Option<u16>,
    /// Login user.
    pub user: Option<String>,
    /// Windows domain of the user.
    pub domain: Option<String>,
    /// Name of a named secret with the password (like `password_secret` of `[[ssh]]`).
    pub password_secret: Option<String>,
    /// `auto` (default), `server`, a locale such as `de-DE` or a hexadecimal layout id; see
    /// [`RdpKeyboardLayout`].
    pub keyboard_layout: Option<String>,
    /// Text clipboard shared with the remote desktop; `None`: on (the default).
    pub clipboard: Option<bool>,
    /// Send the navigation keys (Ctrl+Shift+... between blocks, Ctrl+Alt+Arrow between tabs) to the session
    /// instead of running them in Tangram; `None`: off (they stay local).
    pub send_navigation_keys: Option<bool>,
    /// Allow the old "Standard RDP Security" (RC4 without TLS) for servers that speak nothing else; `None`: off.
    /// Without it the encryption is never offered, so nobody in the network can force a connection down to it.
    pub legacy_security: Option<bool>,
    /// Send the user name before TLS, unencrypted (X.224 cookie `mstshash`; only connection brokers need it);
    /// `None`: off.
    pub send_user_name: Option<bool>,
    /// Tags in the connections block; empty = none.
    pub tags: Vec<String>,
    /// The group of older versions: ignored, but kept when the entry is written again.
    pub group: Option<String>,
    /// Where new blocks of this connection open; not set = as in the settings.
    pub open_in_tab: Option<OpenInTab>,
}

/// The tags of a WSL distribution (`[[wsl]]`): distributions come from the system, so the assignment is all
/// this file knows about them.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OwnWsl {
    /// Name of the distribution.
    pub name: String,
    /// Tags in the connections block; empty = none.
    pub tags: Vec<String>,
    /// The group of older versions: ignored, but kept when the entry is written again.
    pub group: Option<String>,
    /// Where new blocks of this distribution open; not set = as in the settings.
    pub open_in_tab: Option<OpenInTab>,
}

/// The keyboard layout an RDP connection reports to the server (`keyboard_layout` of `[[rdp]]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RdpKeyboardLayout {
    /// The layout that is active in this program's window when connecting (the default).
    #[default]
    Auto,
    /// Report nothing; the server uses its own default layout (id 0).
    Server,
    /// A Windows keyboard layout id (low word: language id), e.g. `0x0407`.
    Id(u32),
}

/// Locales for `keyboard_layout` and the Windows language id each stands for.
const KEYBOARD_LOCALES: &[(&str, u32)] = &[
    ("cs-CZ", 0x0405),
    ("da-DK", 0x0406),
    ("de-AT", 0x0C07),
    ("de-CH", 0x0807),
    ("de-DE", 0x0407),
    ("en-AU", 0x0C09),
    ("en-CA", 0x1009),
    ("en-GB", 0x0809),
    ("en-US", 0x0409),
    ("es-ES", 0x0C0A),
    ("fi-FI", 0x040B),
    ("fr-BE", 0x080C),
    ("fr-CH", 0x100C),
    ("fr-FR", 0x040C),
    ("hu-HU", 0x040E),
    ("it-IT", 0x0410),
    ("ja-JP", 0x0411),
    ("nb-NO", 0x0414),
    ("nl-NL", 0x0413),
    ("pl-PL", 0x0415),
    ("pt-BR", 0x0416),
    ("pt-PT", 0x0816),
    ("ru-RU", 0x0419),
    ("sv-SE", 0x041D),
    ("tr-TR", 0x041F),
];

/// Locales that `keyboard_layout` accepts (for the selection list of the editor).
pub fn rdp_keyboard_locales() -> impl Iterator<Item = &'static str> {
    KEYBOARD_LOCALES.iter().map(|(n, _)| *n)
}

impl RdpKeyboardLayout {
    /// Parses the text of `keyboard_layout`: `auto`, `server`, a locale of the list or a hexadecimal
    /// id (`0x0407` or `00000407`, at most 8 digits, not 0). Empty text means `auto`.
    pub fn parse(text: &str) -> Result<Self, Text> {
        let t = text.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        if t.eq_ignore_ascii_case("server") {
            return Ok(Self::Server);
        }
        if let Some((_, id)) = KEYBOARD_LOCALES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(t))
        {
            return Ok(Self::Id(*id));
        }
        let digits = t
            .strip_prefix("0x")
            .or_else(|| t.strip_prefix("0X"))
            .unwrap_or(t);
        if !digits.is_empty()
            && digits.len() <= 8
            && digits.chars().all(|c| c.is_ascii_hexdigit())
            && let Ok(id) = u32::from_str_radix(digits, 16)
            && id != 0
        {
            return Ok(Self::Id(id));
        }
        Err(m::unknown_keyboard_layout(t))
    }

    /// The value for `tangram-rdp`'s `keyboard_layout`; `None` for `Auto` (the caller asks the system).
    pub fn id(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::Server => Some(0),
            Self::Id(id) => Some(id),
        }
    }
}

impl OwnRdp {
    /// The keyboard layout of the entry (an invalid text is refused when loading, so it counts as
    /// `auto` here).
    pub fn keyboard(&self) -> RdpKeyboardLayout {
        self.keyboard_layout
            .as_deref()
            .and_then(|t| RdpKeyboardLayout::parse(t).ok())
            .unwrap_or_default()
    }

    /// Whether the text clipboard is shared (default: yes).
    pub fn clipboard_enabled(&self) -> bool {
        self.clipboard.unwrap_or(true)
    }

    /// Whether the navigation keys go to the session (default: no, they stay with Tangram).
    pub fn send_navigation(&self) -> bool {
        self.send_navigation_keys.unwrap_or(false)
    }

    /// Whether the old "Standard RDP Security" (RC4) may be used (default: no).
    pub fn legacy_security_allowed(&self) -> bool {
        self.legacy_security.unwrap_or(false)
    }

    /// Whether the user name goes to the server before TLS (default: no).
    pub fn sends_user_name(&self) -> bool {
        self.send_user_name.unwrap_or(false)
    }

    /// TCP port (default 3389).
    pub fn port_or_default(&self) -> u16 {
        self.port.unwrap_or(3389)
    }

    /// Whether this entry points to the typed target: same host, port, user and domain (ignoring case; a missing
    /// user or domain only equals a missing one).
    pub fn is_target(&self, t: &RdpTarget) -> bool {
        let same = |a: Option<&str>, b: Option<&str>| match (
            a.map(str::trim).filter(|s| !s.is_empty()),
            b.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        same(self.host.as_deref(), Some(&t.host))
            && self.port_or_default() == t.port.unwrap_or(3389)
            && same(self.user.as_deref(), t.user.as_deref())
            && same(self.domain.as_deref(), t.domain.as_deref())
    }

    /// A new entry for a typed target. The name is the host; if that is taken (by an entry or one of
    /// `taken`), `user@host`, then with the port, then numbered.
    pub fn for_target(existing: &[OwnRdp], taken: &[&str], t: &RdpTarget) -> OwnRdp {
        let free = |n: &str| {
            !existing.iter().any(|e| e.name.eq_ignore_ascii_case(n))
                && !taken.iter().any(|e| e.eq_ignore_ascii_case(n))
        };
        let user = t.user.as_deref().map(|u| match &t.domain {
            Some(d) => format!("{d}\\{u}@"),
            None => format!("{u}@"),
        });
        let user = user.unwrap_or_default();
        let port = t.port.map(|p| format!(":{p}")).unwrap_or_default();
        let name = [
            t.host.clone(),
            format!("{user}{}", t.host),
            format!("{user}{}{port}", t.host),
        ]
        .into_iter()
        .find(|n| free(n))
        .unwrap_or_else(|| {
            let base = format!("{user}{}{port}", t.host);
            (2..)
                .map(|i| format!("{base} ({i})"))
                .find(|n| free(n))
                .unwrap_or(base)
        });
        OwnRdp {
            name,
            host: Some(t.host.clone()),
            port: t.port,
            user: t.user.clone(),
            domain: t.domain.clone(),
            ..OwnRdp::default()
        }
    }
}

/// The content of `connections.toml`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OwnConnections {
    /// The `[[ssh]]` entries.
    pub ssh: Vec<OwnSsh>,
    /// The `[[rdp]]` entries.
    pub rdp: Vec<OwnRdp>,
    /// The `[[wsl]]` entries.
    pub wsl: Vec<OwnWsl>,
}

/// Description of one field of `connections.toml`, for the example file and a future UI.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionFieldDef {
    /// `ssh`, `rdp` or `wsl`.
    pub table: &'static str,
    /// Name of the field in the table.
    pub key: &'static str,
    /// Example value as TOML text.
    pub example: &'static str,
    /// Description (catalog `config_schema`), also the comment in the example file.
    description: fn() -> Text,
}

impl ConnectionFieldDef {
    /// Description for users.
    pub fn description(&self) -> Text {
        (self.description)()
    }
}

const fn field(
    table: &'static str,
    key: &'static str,
    example: &'static str,
    description: fn() -> Text,
) -> ConnectionFieldDef {
    ConnectionFieldDef {
        table,
        key,
        example,
        description,
    }
}

static FIELDS: &[ConnectionFieldDef] = &[
    field("ssh", "name", "\"build\"", s::ssh_name),
    field("ssh", "host", "\"build.example.org\"", s::ssh_host),
    field("ssh", "user", "\"deploy\"", s::ssh_user),
    field("ssh", "port", "22", s::ssh_port),
    field(
        "ssh",
        "identity_file",
        "\"~/.ssh/id_ed25519\"",
        s::ssh_identity_file,
    ),
    field(
        "ssh",
        "proxy_jump",
        "\"bastion,admin@jump2:2222\"",
        s::ssh_proxy_jump,
    ),
    field("ssh", "shell", "\"bash\"", s::ssh_shell),
    field("ssh", "init_script", "\"cd /srv/app\"", s::ssh_init_script),
    field(
        "ssh",
        "font_family",
        "\"Cascadia Mono\"",
        s::ssh_font_family,
    ),
    field("ssh", "font_size", "14.0", s::ssh_font_size),
    field("ssh", "theme", "\"Campbell\"", s::ssh_theme),
    field("ssh", "durable", "false", s::ssh_durable),
    field("ssh", "durable_orphan", "\"7d\"", s::ssh_durable_orphan),
    field("ssh", "helper", "false", s::ssh_helper),
    field("ssh", "helper_update", "\"ask\"", s::ssh_helper_update),
    field(
        "ssh",
        "password_secret",
        "\"build-password\"",
        s::ssh_password_secret,
    ),
    field(
        "ssh",
        "passphrase_secret",
        "\"build-passphrase\"",
        s::ssh_passphrase_secret,
    ),
    field(
        "ssh",
        "ignore_ssh_config",
        "false",
        s::ssh_ignore_ssh_config,
    ),
    field("ssh", "tags", "[\"customerA\", \"prod\"]", s::ssh_tags),
    field("ssh", "open_in_tab", "\"tab\"", s::ssh_open_in_tab),
    field("rdp", "name", "\"office-pc\"", s::rdp_name),
    field("rdp", "host", "\"pc01.example.org\"", s::rdp_host),
    field("rdp", "port", "3389", s::rdp_port),
    field("rdp", "user", "\"jdoe\"", s::rdp_user),
    field("rdp", "domain", "\"CORP\"", s::rdp_domain),
    field(
        "rdp",
        "password_secret",
        "\"office-pc-password\"",
        s::rdp_password_secret,
    ),
    field(
        "rdp",
        "keyboard_layout",
        "\"de-DE\"",
        s::rdp_keyboard_layout,
    ),
    field("rdp", "clipboard", "false", s::rdp_clipboard),
    field("rdp", "tags", "[\"customerA\", \"prod\"]", s::rdp_tags),
    field("rdp", "open_in_tab", "\"beside\"", s::rdp_open_in_tab),
    field("wsl", "name", "\"Ubuntu\"", s::wsl_name),
    field("wsl", "tags", "[\"customerA\", \"dev\"]", s::wsl_tags),
    field("wsl", "open_in_tab", "\"tab\"", s::wsl_open_in_tab),
];

/// All fields of `connections.toml` with their descriptions.
pub fn connection_fields() -> &'static [ConnectionFieldDef] {
    FIELDS
}

/// The comment at the top of `connections.toml`, in the current language.
fn header() -> String {
    let mut s = String::new();
    push_comment(&mut s, &x::connections_header());
    s
}

impl OwnConnections {
    /// Parses the text of a `connections.toml`; errors carry line and column.
    pub fn parse(src: &str, file: &Path) -> Result<Self, ConfigIssue> {
        let this: Self = toml::from_str(src).map_err(|e| {
            let (line, column) = e
                .span()
                .map(|s| line_col(src, s.start))
                .map_or((None, None), |(l, c)| (Some(l), Some(c)));
            ConfigIssue {
                file: file.to_path_buf(),
                line,
                column,
                message: Text::data(e.message()),
            }
        })?;
        for (i, s) in this.ssh.iter().enumerate() {
            if s.name.trim().is_empty() {
                return Err(ConfigIssue::new(file, m::ssh_entry_no_name(i + 1)));
            }
        }
        for (i, w) in this.wsl.iter().enumerate() {
            if w.name.trim().is_empty() {
                return Err(ConfigIssue::new(file, m::wsl_entry_no_name(i + 1)));
            }
        }
        for (i, r) in this.rdp.iter().enumerate() {
            if r.name.trim().is_empty() {
                return Err(ConfigIssue::new(file, m::rdp_entry_no_name(i + 1)));
            }
            if let Some(t) = &r.keyboard_layout
                && let Err(e) = RdpKeyboardLayout::parse(t)
            {
                return Err(ConfigIssue::new(file, m::rdp_keyboard_layout(e, &r.name)));
            }
        }
        Ok(this)
    }

    /// Loads `path`; a missing file gives an empty set.
    pub fn load(path: &Path) -> Result<Self, ConfigIssue> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        Self::parse(&read_file(path)?, path)
    }

    /// The own SSH entry called `name` (case-insensitive).
    pub fn find_ssh(&self, name: &str) -> Option<&OwnSsh> {
        self.ssh.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// TOML text of the whole model (header comment plus all entries).
    pub fn to_toml(&self) -> String {
        let mut out = header();
        for e in &self.ssh {
            out.push_str("\n[[ssh]]\n");
            kv(&mut out, "name", Some(q(&e.name)));
            kv(&mut out, "host", e.host.as_deref().map(q));
            kv(&mut out, "user", e.user.as_deref().map(q));
            kv(&mut out, "port", e.port.map(|p| p.to_string()));
            kv(&mut out, "identity_file", e.identity_file.as_deref().map(q));
            kv(&mut out, "proxy_jump", e.proxy_jump.as_deref().map(q));
            kv(&mut out, "shell", e.shell.as_deref().map(q));
            kv(&mut out, "init_script", e.init_script.as_deref().map(q));
            kv(&mut out, "font_family", e.font_family.as_deref().map(q));
            kv(&mut out, "font_size", e.font_size.map(float));
            kv(&mut out, "theme", e.theme.as_deref().map(q));
            kv(&mut out, "durable", e.durable.map(|b| b.to_string()));
            kv(
                &mut out,
                "durable_orphan",
                e.durable_orphan.map(|o| q(o.as_str())),
            );
            kv(&mut out, "helper", e.helper.map(|b| b.to_string()));
            kv(
                &mut out,
                "helper_update",
                e.helper_update.map(|u| q(u.as_str())),
            );
            kv(
                &mut out,
                "password_secret",
                e.password_secret.as_deref().map(q),
            );
            kv(
                &mut out,
                "passphrase_secret",
                e.passphrase_secret.as_deref().map(q),
            );
            if e.ignore_ssh_config {
                kv(&mut out, "ignore_ssh_config", Some("true".into()));
            }
            kv(&mut out, "tags", tags_value(&e.tags));
            kv(&mut out, "group", e.group.as_deref().map(q));
            kv(
                &mut out,
                "open_in_tab",
                e.open_in_tab.map(|o| q(o.as_str())),
            );
        }
        for e in &self.rdp {
            out.push_str("\n[[rdp]]\n");
            kv(&mut out, "name", Some(q(&e.name)));
            kv(&mut out, "host", e.host.as_deref().map(q));
            kv(&mut out, "port", e.port.map(|p| p.to_string()));
            kv(&mut out, "user", e.user.as_deref().map(q));
            kv(&mut out, "domain", e.domain.as_deref().map(q));
            kv(
                &mut out,
                "password_secret",
                e.password_secret.as_deref().map(q),
            );
            kv(
                &mut out,
                "keyboard_layout",
                e.keyboard_layout.as_deref().map(q),
            );
            kv(&mut out, "clipboard", e.clipboard.map(|b| b.to_string()));
            kv(
                &mut out,
                "send_navigation_keys",
                e.send_navigation_keys.map(|b| b.to_string()),
            );
            kv(
                &mut out,
                "legacy_security",
                e.legacy_security.map(|b| b.to_string()),
            );
            kv(
                &mut out,
                "send_user_name",
                e.send_user_name.map(|b| b.to_string()),
            );
            kv(&mut out, "tags", tags_value(&e.tags));
            kv(&mut out, "group", e.group.as_deref().map(q));
            kv(
                &mut out,
                "open_in_tab",
                e.open_in_tab.map(|o| q(o.as_str())),
            );
        }
        for e in &self.wsl {
            out.push_str(
                "
[[wsl]]
",
            );
            kv(&mut out, "name", Some(q(&e.name)));
            kv(&mut out, "tags", tags_value(&e.tags));
            kv(&mut out, "group", e.group.as_deref().map(q));
            kv(
                &mut out,
                "open_in_tab",
                e.open_in_tab.map(|o| q(o.as_str())),
            );
        }
        out
    }

    /// Writes the file atomically (temporary file in the same folder, then rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        write_atomic(path, &self.to_toml())
    }
}

fn kv(out: &mut String, key: &str, value: Option<String>) {
    if let Some(v) = value {
        out.push_str(key);
        out.push_str(" = ");
        out.push_str(&v);
        out.push('\n');
    }
}

fn float(f: f64) -> String {
    let s = format!("{f:?}");
    if s.contains(['.', 'e', 'E', 'n', 'i']) {
        s
    } else {
        format!("{s}.0")
    }
}

/// TOML basic string.
fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Text of the commented example `connections.toml` created on first start, with the comments in the
/// current language (keys and values are the same in every language).
pub fn example_connections_file() -> String {
    let mut s = header();
    s.push('\n');
    push_comment(&mut s, &x::connections_intro());
    for table in ["ssh", "rdp", "wsl"] {
        s.push_str(&format!("\n# [[{table}]]\n"));
        for f in FIELDS.iter().filter(|f| f.table == table) {
            push_comment(&mut s, &f.description());
            s.push_str(&format!("# {} = {}\n", f.key, f.example));
        }
    }
    s
}

/// Creates `connections.toml` with the commented example if it does not exist yet.
/// Returns `true` if the file was created. An existing file is never touched.
pub fn ensure_connections_file(paths: &Paths) -> std::io::Result<bool> {
    let file = paths.connections_file();
    if file.exists() {
        return Ok(false);
    }
    crate::edit::write_atomic(&file, &example_connections_file())?;
    Ok(true)
}

/// What an edit of `connections.toml` did.
enum Change {
    /// Nothing to write.
    None,
    /// The lossless document was changed.
    Doc,
    /// A new `[[key]]` block is to be appended to the text.
    Append(&'static str, Table),
    /// Several new blocks, appended in this order.
    AppendMany(Vec<(&'static str, Table)>),
    /// The document was (perhaps) changed, and new blocks are appended to its text in this order.
    DocAndAppend(Vec<(&'static str, Table)>),
}

mod batch;
pub use batch::{BatchOp, BatchOutcome, apply_batch};

/// Applies `f` to the lossless document of `connections.toml` and writes the result atomically.
/// The existing file must be valid and the result is validated again; on any error nothing is
/// written. A missing file starts with the header comment.
fn edit(
    paths: &Paths,
    f: impl FnOnce(&mut DocumentMut) -> Result<Change, ConfigIssue>,
) -> Result<bool, ConfigIssue> {
    let file = paths.connections_file();
    let (src, bom) = if file.is_file() {
        let raw = std::fs::read_to_string(&file).map_err(|e| read_error(&file, &e))?;
        let text = strip_bom(&raw).to_string();
        OwnConnections::parse(&text, &file)?;
        let bom = text.len() != raw.len();
        (text, bom)
    } else {
        (header(), false)
    };
    let mut doc = parse_doc(&src, &file)?;
    let in_file = |mut e: ConfigIssue| {
        e.file = file.clone();
        e
    };
    let new = match f(&mut doc).map_err(in_file)? {
        Change::None => return Ok(false),
        Change::Doc => same_eol(&src, doc.to_string()),
        Change::Append(key, entry) => append_array_table(&src, &[key], entry),
        Change::AppendMany(list) => list.into_iter().fold(src.clone(), |text, (key, entry)| {
            append_array_table(&text, &[key], entry)
        }),
        Change::DocAndAppend(list) => {
            let base = same_eol(&src, doc.to_string());
            list.into_iter().fold(base, |text, (key, entry)| {
                append_array_table(&text, &[key], entry)
            })
        }
    };
    OwnConnections::parse(&new, &file)?;
    let out = if bom { format!("\u{feff}{new}") } else { new };
    write_atomic(&file, &out).map_err(|e| save_error(&file, m::what_connections(), &e))?;
    Ok(true)
}

fn name_of(t: &Table) -> &str {
    t.get("name").and_then(Item::as_str).unwrap_or_default()
}

/// Updates the entry called `name` (case-insensitive) field by field, or asks for a new block
/// to be appended.
fn upsert_entry(
    doc: &mut DocumentMut,
    key: &'static str,
    name: &str,
    fill: impl FnOnce(&mut Table),
) -> Result<Change, ConfigIssue> {
    let existing = doc
        .get_mut(key)
        .and_then(Item::as_array_of_tables_mut)
        .and_then(|list| {
            let i = list
                .iter()
                .position(|t| name_of(t).eq_ignore_ascii_case(name))?;
            list.get_mut(i)
        });
    if let Some(t) = existing {
        fill(t);
        return Ok(Change::Doc);
    }
    if doc
        .get(key)
        .is_some_and(|i| i.as_array_of_tables().is_none())
    {
        return Err(ConfigIssue::new("", m::unusual_form(key)));
    }
    let mut t = Table::new();
    fill(&mut t);
    Ok(Change::Append(key, t))
}

fn remove_entries(doc: &mut DocumentMut, key: &str, name: &str) -> Change {
    let Some(list) = doc.get_mut(key).and_then(Item::as_array_of_tables_mut) else {
        return Change::None;
    };
    let before = list.len();
    let mut i = 0;
    while i < list.len() {
        if list
            .get(i)
            .is_some_and(|t| name_of(t).eq_ignore_ascii_case(name))
        {
            list.remove(i);
        } else {
            i += 1;
        }
    }
    let changed = list.len() != before;
    if list.is_empty() {
        doc.remove(key);
    }
    if changed { Change::Doc } else { Change::None }
}

/// `["a", "b"]` for the tags (written only when there are some).
fn tags_item(tags: &[String]) -> Option<Value> {
    (!tags.is_empty()).then(|| Value::Array(tags.iter().map(|t| Value::from(t.as_str())).collect()))
}

/// The same as TOML text for [`OwnConnections::to_toml`].
fn tags_value(tags: &[String]) -> Option<String> {
    (!tags.is_empty()).then(|| {
        let list: Vec<String> = tags.iter().map(|t| q(t)).collect();
        format!("[{}]", list.join(", "))
    })
}

pub(crate) fn fill_ssh(t: &mut Table, e: &OwnSsh) {
    let text = |s: &Option<String>| s.as_deref().map(Value::from);
    set_field(t, "name", Some(Value::from(e.name.as_str())));
    set_field(t, "host", text(&e.host));
    set_field(t, "user", text(&e.user));
    set_field(t, "port", e.port.map(|p| Value::from(i64::from(p))));
    set_field(t, "identity_file", text(&e.identity_file));
    set_field(t, "proxy_jump", text(&e.proxy_jump));
    set_field(t, "shell", text(&e.shell));
    set_field(t, "init_script", text(&e.init_script));
    set_field(t, "font_family", text(&e.font_family));
    set_field(t, "font_size", e.font_size.map(Value::from));
    set_field(t, "theme", text(&e.theme));
    set_field(t, "durable", e.durable.map(Value::from));
    set_field(
        t,
        "durable_orphan",
        e.durable_orphan.map(|o| Value::from(o.as_str())),
    );
    set_field(t, "helper", e.helper.map(Value::from));
    set_field(
        t,
        "helper_update",
        e.helper_update.map(|u| Value::from(u.as_str())),
    );
    set_field(t, "password_secret", text(&e.password_secret));
    set_field(t, "passphrase_secret", text(&e.passphrase_secret));
    set_field(
        t,
        "ignore_ssh_config",
        e.ignore_ssh_config.then(|| Value::from(true)),
    );
    set_field(t, "tags", tags_item(&e.tags));
    set_field(
        t,
        "open_in_tab",
        e.open_in_tab.map(|o| Value::from(o.as_str())),
    );
}

pub(crate) fn fill_rdp(t: &mut Table, e: &OwnRdp) {
    let text = |s: &Option<String>| s.as_deref().map(Value::from);
    set_field(t, "name", Some(Value::from(e.name.as_str())));
    set_field(t, "host", text(&e.host));
    set_field(t, "port", e.port.map(|p| Value::from(i64::from(p))));
    set_field(t, "user", text(&e.user));
    set_field(t, "domain", text(&e.domain));
    set_field(t, "password_secret", text(&e.password_secret));
    set_field(t, "keyboard_layout", text(&e.keyboard_layout));
    set_field(t, "clipboard", e.clipboard.map(Value::from));
    set_field(
        t,
        "send_navigation_keys",
        e.send_navigation_keys.map(Value::from),
    );
    set_field(t, "legacy_security", e.legacy_security.map(Value::from));
    set_field(t, "send_user_name", e.send_user_name.map(Value::from));
    set_field(t, "tags", tags_item(&e.tags));
    set_field(
        t,
        "open_in_tab",
        e.open_in_tab.map(|o| Value::from(o.as_str())),
    );
}

/// Adds an own SSH entry or replaces the one with the same name (case-insensitive). Comments
/// and other entries of the file stay.
///
/// Fails (and leaves the file alone) if the existing `connections.toml` is invalid.
pub fn upsert_ssh(paths: &Paths, entry: OwnSsh) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        upsert_entry(doc, "ssh", &entry.name, |t| fill_ssh(t, &entry))
    })
    .map(|_| ())
}

/// Sets only the helper fields (`helper`, `helper_update`; `None` removes the field) of the SSH entry `name`,
/// leaving its other fields and comments alone. Without an entry of that name one is added that holds
/// just the name and these fields (for a host from `~/.ssh/config` an override of only these settings); a typed
/// target (`user@host:port`) gets its host, user and port as well, so it keeps pointing to the same machine.
pub fn set_ssh_helper(
    paths: &Paths,
    name: &str,
    helper: Option<bool>,
    update: Option<HelperUpdate>,
) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        upsert_entry(doc, "ssh", name, |t| {
            name_new_entry(t, name);
            set_field(t, "helper", helper.map(Value::from));
            set_field(t, "helper_update", update.map(|u| Value::from(u.as_str())));
        })
    })
    .map(|_| ())
}

/// Writes `durable` of the SSH connection `name` (the answer to "Dauerhafte Sitzung verwenden?" with
/// "Nicht mehr fragen"); `None` removes it (ask again). Creates the entry like [`set_ssh_helper`].
pub fn set_ssh_durable(
    paths: &Paths,
    name: &str,
    durable: Option<bool>,
) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        upsert_entry(doc, "ssh", name, |t| {
            name_new_entry(t, name);
            set_field(t, "durable", durable.map(Value::from));
        })
    })
    .map(|_| ())
}

/// A new entry for a connection that had none (an alias of `~/.ssh/config` or a typed target): its name, and for a
/// typed target (`user@host:port`) where it points.
fn name_new_entry(t: &mut Table, name: &str) {
    if t.get("name").is_none() {
        set_field(t, "name", Some(Value::from(name)));
        if name.contains(['@', ':'])
            && let Ok(target) = parse_target(name)
        {
            set_field(t, "host", Some(Value::from(target.host.as_str())));
            set_field(t, "user", target.user.as_deref().map(Value::from));
            set_field(t, "port", target.port.map(|p| Value::from(i64::from(p))));
        }
    }
}

/// Sets the tags (empty: none) and `open_in_tab` of WSL distribution `name`. The entry is written only while it
/// holds one of them (or a `group` of an older version, which stays) and removed otherwise, so the file does
/// not collect empty entries.
pub fn set_wsl_options(
    paths: &Paths,
    name: &str,
    tags: &[String],
    open_in_tab: Option<OpenInTab>,
) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        let has_legacy_group = doc
            .get("wsl")
            .and_then(Item::as_array_of_tables)
            .is_some_and(|l| {
                l.iter()
                    .any(|t| name_of(t).eq_ignore_ascii_case(name) && t.contains_key("group"))
            });
        if tags.is_empty() && open_in_tab.is_none() && !has_legacy_group {
            return Ok(remove_entries(doc, "wsl", name));
        }
        upsert_entry(doc, "wsl", name, |t| {
            set_field(t, "name", Some(Value::from(name)));
            set_field(t, "tags", tags_item(tags));
            set_field(
                t,
                "open_in_tab",
                open_in_tab.map(|o| Value::from(o.as_str())),
            );
        })
    })
    .map(|_| ())
}

/// Adds or replaces an own RDP entry (case-insensitive name; comments and other entries stay).
pub fn upsert_rdp(paths: &Paths, entry: OwnRdp) -> Result<(), ConfigIssue> {
    edit(paths, |doc| {
        upsert_entry(doc, "rdp", &entry.name, |t| fill_rdp(t, &entry))
    })
    .map(|_| ())
}

/// Remembers a typed RDP target after a successful connection: appends `entry` unless an entry of that name
/// exists (case-insensitive). Returns whether it was added.
pub fn remember_rdp(paths: &Paths, entry: &OwnRdp) -> Result<bool, ConfigIssue> {
    edit(paths, |doc| {
        let exists = doc
            .get("rdp")
            .and_then(Item::as_array_of_tables)
            .is_some_and(|l| {
                l.iter()
                    .any(|t| name_of(t).eq_ignore_ascii_case(&entry.name))
            });
        if exists {
            return Ok(Change::None);
        }
        upsert_entry(doc, "rdp", &entry.name, |t| fill_rdp(t, entry))
    })
}

/// Appends imported connections (MobaXterm) in one write. Entries are only ever added: one whose name is
/// taken by now (case-insensitive, SSH and RDP) is left out, existing entries and comments stay as they are.
/// The key files of the added entries are remembered as imported (`key_paths.toml`): on another computer they are
/// only opened after a question. Returns how many were added.
pub fn import_entries(
    paths: &Paths,
    entries: &[crate::mobaxterm::ImportEntry],
) -> Result<usize, ConfigIssue> {
    use crate::mobaxterm::ImportEntry;
    // Recorded first: written without the record, an entry's key file would count as entered by the user. A value
    // of an entry that is left out below does no harm.
    let keys: Vec<String> = entries
        .iter()
        .filter_map(|e| match e {
            ImportEntry::Ssh(s) => s.identity_file.clone(),
            ImportEntry::Rdp(_) => None,
        })
        .collect();
    crate::key_paths::record_imported_key_paths(paths, &keys)?;
    let mut added = 0;
    edit(paths, |doc| {
        let mut taken: Vec<String> = ["ssh", "rdp"]
            .iter()
            .filter_map(|k| doc.get(k).and_then(Item::as_array_of_tables))
            .flat_map(|l| l.iter().map(|t| name_of(t).to_lowercase()))
            .collect();
        for key in ["ssh", "rdp"] {
            if doc
                .get(key)
                .is_some_and(|i| i.as_array_of_tables().is_none())
            {
                return Err(ConfigIssue::new("", m::unusual_form(key)));
            }
        }
        let mut list = Vec::new();
        for e in entries {
            let lower = e.name().to_lowercase();
            if lower.trim().is_empty() || taken.contains(&lower) {
                continue;
            }
            taken.push(lower);
            let mut t = Table::new();
            match e {
                ImportEntry::Ssh(s) => {
                    fill_ssh(&mut t, s);
                    list.push(("ssh", t));
                }
                ImportEntry::Rdp(r) => {
                    fill_rdp(&mut t, r);
                    list.push(("rdp", t));
                }
            }
        }
        added = list.len();
        Ok(if list.is_empty() {
            Change::None
        } else {
            Change::AppendMany(list)
        })
    })?;
    Ok(added)
}

/// Removes the own SSH entry `name`; `true` if there was one.
pub fn remove_ssh(paths: &Paths, name: &str) -> Result<bool, ConfigIssue> {
    edit(paths, |doc| Ok(remove_entries(doc, "ssh", name)))
}

/// Removes the own RDP entry `name`; `true` if there was one.
pub fn remove_rdp(paths: &Paths, name: &str) -> Result<bool, ConfigIssue> {
    edit(paths, |doc| Ok(remove_entries(doc, "rdp", name)))
}

/// Remembers a hand-typed `user@host[:port]` after a successful connection as an own entry named
/// like the input (`user@host:port`). Returns the entry if it was added, `None` if an entry of that
/// name already exists. The caller decides whether the input is worth remembering (e.g. that it
/// is not an alias from `~/.ssh/config`).
pub fn remember_target(paths: &Paths, input: &str) -> Result<Option<OwnSsh>, ConfigIssue> {
    let target = parse_target(input)
        .map_err(|e: ResolveError| ConfigIssue::new(paths.connections_file(), e.text()))?;
    let mut name = String::new();
    if let Some(u) = &target.user {
        name.push_str(u);
        name.push('@');
    }
    if target.host.contains(':') {
        name.push_str(&format!("[{}]", target.host));
    } else {
        name.push_str(&target.host);
    }
    if let Some(p) = target.port {
        name.push_str(&format!(":{p}"));
    }
    let entry = OwnSsh {
        name,
        host: Some(target.host),
        user: target.user,
        port: target.port,
        ..OwnSsh::default()
    };
    let added = edit(paths, |doc| {
        let exists = doc
            .get("ssh")
            .and_then(Item::as_array_of_tables)
            .is_some_and(|l| {
                l.iter()
                    .any(|t| name_of(t).eq_ignore_ascii_case(&entry.name))
            });
        if exists {
            return Ok(Change::None);
        }
        upsert_entry(doc, "ssh", &entry.name, |t| fill_ssh(t, &entry))
    })?;
    Ok(added.then_some(entry))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testutil::TempDir;
    use tangram_i18n::Lang;

    fn full() -> OwnConnections {
        OwnConnections {
            ssh: vec![
                OwnSsh {
                    name: "build \"main\"".into(),
                    host: Some("build.example.org".into()),
                    user: Some("deploy".into()),
                    port: Some(2222),
                    identity_file: Some("C:\\keys\\id".into()),
                    proxy_jump: Some("jump,u@j2:22".into()),
                    shell: Some("bash".into()),
                    init_script: Some("cd /srv\nls".into()),
                    font_family: Some("Cascadia Mono".into()),
                    font_size: Some(13.0),
                    theme: Some("Campbell".into()),
                    durable: Some(true),
                    durable_orphan: Some(DurableOrphan::Week),
                    helper: Some(false),
                    helper_update: Some(HelperUpdate::Ask),
                    password_secret: Some("build-pw".into()),
                    passphrase_secret: Some("build-key".into()),
                    ignore_ssh_config: true,
                    tags: vec!["Kunde A".into(), "prod".into()],
                    group: Some("Kunde A/Prod".into()),
                    open_in_tab: Some(OpenInTab::Tab),
                },
                OwnSsh {
                    name: "min".into(),
                    ..OwnSsh::default()
                },
            ],
            rdp: vec![OwnRdp {
                name: "Büro".into(),
                host: Some("pc".into()),
                port: Some(3389),
                user: Some("ich".into()),
                domain: Some("FIRMA".into()),
                password_secret: Some("buero".into()),
                keyboard_layout: Some("de-DE".into()),
                clipboard: Some(false),
                send_navigation_keys: Some(true),
                legacy_security: Some(true),
                send_user_name: Some(true),
                tags: vec!["büro".into()],
                group: Some("Büro".into()),
                open_in_tab: Some(OpenInTab::Beside),
            }],
            wsl: vec![OwnWsl {
                name: "Ubuntu".into(),
                tags: vec!["dev".into()],
                group: Some("Kunde A/Dev".into()),
                open_in_tab: Some(OpenInTab::Tab),
            }],
        }
    }

    /// Without a value a durable session never ends by itself; every value of the file stays as it is.
    #[test]
    fn orphaned_sessions_never_end_unless_the_file_says_so() {
        let read = |line: &str| {
            let text = format!("[[ssh]]\nname = \"web\"\n{line}");
            let own = OwnConnections::parse(&text, Path::new("c.toml")).unwrap();
            own.ssh[0].durable_orphan
        };
        assert_eq!(read(""), None);
        assert_eq!(DurableOrphan::default().seconds(), None);
        for (value, secs) in [
            ("never", None),
            ("1d", Some(86_400)),
            ("7d", Some(7 * 86_400)),
            ("30d", Some(30 * 86_400)),
        ] {
            let got = read(&format!("durable_orphan = \"{value}\"")).unwrap();
            assert_eq!((got.as_str(), got.seconds()), (value, secs));
        }
    }

    #[test]
    fn round_trip_keeps_everything() {
        let own = full();
        let back = OwnConnections::parse(&own.to_toml(), Path::new("c.toml")).unwrap();
        assert_eq!(back, own);
    }

    #[test]
    fn example_file_parses_to_empty_and_uncommented_is_valid() {
        for lang in [Lang::De, Lang::En] {
            example_file_parses_in(lang);
        }
    }

    fn example_file_parses_in(lang: Lang) {
        let src = tangram_i18n::with_language(lang, example_connections_file);
        assert!(
            OwnConnections::parse(&src, Path::new("c.toml"))
                .unwrap()
                .ssh
                .is_empty()
        );
        // uncomment the examples: header "# [[x]]" and "# key = value"
        let active: String = src
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(r)
                    if r.starts_with("[[")
                        || r.split_once(" = ").is_some_and(|(k, _)| !k.contains(' ')) =>
                {
                    format!("{r}\n")
                }
                _ => format!("{l}\n"),
            })
            .collect();
        let own = OwnConnections::parse(&active, Path::new("c.toml")).unwrap();
        assert_eq!(own.ssh.len(), 1);
        assert_eq!(own.rdp.len(), 1);
        assert_eq!(own.ssh[0].port, Some(22));
        assert_eq!(own.rdp[0].domain.as_deref(), Some("CORP"));
    }

    #[test]
    fn example_mentions_every_field_in_the_language_at_creation() {
        for lang in [Lang::De, Lang::En] {
            let src = tangram_i18n::with_language(lang, example_connections_file);
            for f in connection_fields() {
                let desc = format!("# {}\n", f.description().resolve_in(lang));
                assert!(src.contains(&desc), "{lang:?} {}", f.key);
                assert!(src.contains(&format!("# {} = ", f.key)), "{}", f.key);
            }
        }
        let de = tangram_i18n::with_language(Lang::De, example_connections_file);
        assert!(
            de.starts_with("# Verbindungen für Tangram Terminal\n#\n# Eigene SSH-Verbindungen")
        );
        let en = tangram_i18n::with_language(Lang::En, example_connections_file);
        assert!(en.starts_with("# Connections of Tangram Terminal\n#\n"));
        assert!(!en.contains(['ä', 'ö', 'ü', 'ß', '„']), "{en}");
    }

    #[test]
    fn keyboard_layout_errors_follow_the_language() {
        let Err(e) = RdpKeyboardLayout::parse("xx-YY") else {
            panic!("xx-YY accepted");
        };
        assert!(
            e.resolve_in(Lang::En)
                .starts_with("Unknown keyboard layout \"xx-YY\"")
        );
        assert!(
            e.resolve_in(Lang::De)
                .starts_with("Unbekanntes Tastaturlayout „xx-YY“")
        );
        let src = "[[rdp]]\nname = \"pc\"\nkeyboard_layout = \"xx\"\n";
        let e = OwnConnections::parse(src, Path::new("c.toml")).unwrap_err();
        assert!(
            e.message
                .resolve_in(Lang::En)
                .starts_with("[[rdp]] \"pc\": keyboard_layout: Unknown keyboard layout")
        );
        let e = OwnConnections::parse("[[rdp]]\nport = 1\n", Path::new("c.toml")).unwrap_err();
        assert_eq!(
            e.message.resolve_in(Lang::En),
            "[[rdp]] entry 1 has no name"
        );
        assert_eq!(
            e.message.resolve_in(Lang::De),
            "Der 1. [[rdp]]-Eintrag hat keinen Namen"
        );
    }

    #[test]
    fn errors_have_positions_and_unknown_keys_are_rejected() {
        let e = OwnConnections::parse("[[ssh]]\nname = \"a\"\nbogus = 1\n", Path::new("c.toml"))
            .unwrap_err();
        assert_eq!(e.line, Some(3));
        let e = OwnConnections::parse("[[ssh]]\nport = 1\n", Path::new("c.toml")).unwrap_err();
        assert!(
            e.message
                .resolve_in(tangram_i18n::Lang::De)
                .contains("Namen")
        );
        assert!(
            OwnConnections::parse("[[ssh]]\nname = \"a\"\nport = 70000\n", Path::new("c")).is_err()
        );
    }

    #[test]
    fn edit_api_creates_updates_removes_and_keeps_rdp() {
        let dir = TempDir::new("own-edit");
        let paths = Paths::in_home(&dir.0);
        assert!(ensure_connections_file(&paths).unwrap());
        assert!(!ensure_connections_file(&paths).unwrap());
        upsert_rdp(
            &paths,
            OwnRdp {
                name: "r".into(),
                host: Some("h".into()),
                ..OwnRdp::default()
            },
        )
        .unwrap();
        upsert_ssh(
            &paths,
            OwnSsh {
                name: "a".into(),
                port: Some(1),
                ..OwnSsh::default()
            },
        )
        .unwrap();
        upsert_ssh(
            &paths,
            OwnSsh {
                name: "A".into(),
                port: Some(2),
                ..OwnSsh::default()
            },
        )
        .unwrap();
        let own = OwnConnections::load(&paths.connections_file()).unwrap();
        assert_eq!(own.ssh.len(), 1);
        assert_eq!(own.ssh[0].port, Some(2));
        assert_eq!(own.rdp.len(), 1);
        assert!(remove_ssh(&paths, "a").unwrap());
        assert!(!remove_ssh(&paths, "a").unwrap());
        let own = OwnConnections::load(&paths.connections_file()).unwrap();
        assert!(own.ssh.is_empty());
        assert_eq!(own.rdp[0].host.as_deref(), Some("h"));
        assert!(remove_rdp(&paths, "R").unwrap());
        assert!(!paths.connections_file().with_extension("toml.tmp").exists());
    }

    #[test]
    fn invalid_file_is_not_overwritten() {
        let dir = TempDir::new("own-invalid");
        let paths = Paths::in_home(&dir.0);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.connections_file(), "[[ssh]\n").unwrap();
        assert!(
            upsert_ssh(
                &paths,
                OwnSsh {
                    name: "x".into(),
                    ..OwnSsh::default()
                }
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(paths.connections_file()).unwrap(),
            "[[ssh]\n"
        );
    }

    #[test]
    fn remembers_typed_targets_once() {
        let dir = TempDir::new("own-remember");
        let paths = Paths::in_home(&dir.0);
        let e = remember_target(&paths, "alice@host.example:2200")
            .unwrap()
            .unwrap();
        assert_eq!(e.name, "alice@host.example:2200");
        assert_eq!(e.port, Some(2200));
        assert!(
            remember_target(&paths, "alice@host.example:2200")
                .unwrap()
                .is_none()
        );
        let e = remember_target(&paths, "bob@[::1]").unwrap().unwrap();
        assert_eq!(e.host.as_deref(), Some("::1"));
        assert_eq!(e.name, "bob@[::1]");
        assert!(remember_target(&paths, "").is_err());
        assert_eq!(
            OwnConnections::load(&paths.connections_file())
                .unwrap()
                .ssh
                .len(),
            2
        );
    }
}

#[cfg(test)]
#[path = "own_edit_tests.rs"]
mod edit_tests;
