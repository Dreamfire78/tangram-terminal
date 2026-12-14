//! The connections block, UI-independent part: the rows of the "Offen" and
//! "Verwalten" sections, the source chips, the edit form with its validation, the confirmation
//! for deleting, and the keyboard state machine. Drawing and the commands' effects are in
//! `connui.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use eframe::egui;
use tangram_config::{
    ConnectionEntry, ConnectionKind, ConnectionSource, Connections, OwnSsh, ShellProfile,
    WslDistribution,
};
use tangram_i18n::{Text, t};
use tangram_ssh::{ConnState, ConnectionKey};

mod rdp_form;
mod tags;

pub(crate) use tags::{MRow, OPEN_ALL_ASK_ABOVE, fold_key};

use crate::picker::Choice;
use crate::sesslist::{PanelAct, SessionsPanel};
use crate::sessmanage::Purpose;
use crate::tabchoice::{ChoiceKey, OpenWhat, TabChoice, TabDest};

// ----- targets and rows ----------------------------------------------------------------------

/// What an action of the connections block or the status bar works on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    /// SSH connection: the name a block opens it with (alias or typed `user@host:port`), and
    /// its key if it is known to the manager (open or ended).
    Ssh {
        name: String,
        key: Option<ConnectionKey>,
    },
    /// WSL distribution.
    Wsl(String),
    /// Local shell profile (id).
    Local(String),
    /// RDP connection (name of the `[[rdp]]` entry).
    Rdp(String),
}

impl Target {
    /// The choice of the connection picker that starts a block for this target (`None`: RDP, which the
    /// picker does not list yet).
    pub fn choice(&self) -> Option<Choice> {
        Some(match self {
            Target::Ssh { name, .. } => Choice::Ssh {
                name: name.clone(),
                typed: false,
            },
            Target::Wsl(d) => Choice::Wsl(d.clone()),
            Target::Local(id) => Choice::Local(id.clone()),
            Target::Rdp(_) => return None,
        })
    }

    /// The spec of a new block for this target.
    pub fn spec(&self) -> tangram_layout::BlockSpec {
        if let Target::Rdp(name) = self {
            return tangram_layout::BlockSpec::Rdp {
                connection: name.clone(),
            };
        }
        match self.choice() {
            Some(c) => crate::picker::spec_for(None, &c),
            None => tangram_layout::BlockSpec::Unknown,
        }
    }
}

/// State of a connection as a colour of the small status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Link {
    Up,
    Busy,
    Down,
}

/// Work that keeps an SSH connection open although no block uses it: file transfers on it and the installation of
/// its helper. The connection closes once it is done (or cancelled in the connections block).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Background {
    /// Transfers that read from or write to the connection (also those being cancelled, until they ended).
    pub transfers: usize,
    /// The helper is being copied to the target.
    pub installing: bool,
    /// Every transfer on it is being cancelled already (they still remove their half-written files).
    pub cancelled: bool,
}

impl Background {
    pub fn any(&self) -> bool {
        self.transfers > 0 || self.installing
    }
}

/// One line of the "Offen" section (also the entries of the status bar menu).
#[derive(Debug, Clone)]
pub(crate) struct OpenRow {
    pub target: Target,
    pub title: String,
    /// Small text next to the title (`user@host:port`, `WSL`).
    pub detail: String,
    /// The status text (resolved when drawn, so it follows the language).
    pub status: Text,
    pub link: Link,
    /// Connected or connecting (counts in the status bar).
    pub live: bool,
    /// Terminal blocks that use it and are open (connected or connecting); ended blocks are
    /// not counted.
    pub blocks: usize,
    /// Blocks that still show the connection but whose session has ended.
    pub ended: usize,
    /// Since when it is connected (SSH).
    pub since: Option<Instant>,
    /// Durable sessions on the target, the children of the row in the tree (SSH, connected, helper running; empty
    /// while none run or unknown).
    pub children: Vec<SessionRow>,
    /// Whether the helper is installed on the target (`None`: not known, e.g. the connection is down).
    pub helper: Option<bool>,
    /// View blocks (directory, processes, …) on the connection; counted with the blocks while it is not down.
    pub views: usize,
    /// Work on the connection (SSH); shown and cancellable while no block uses the connection.
    pub background: Background,
}

impl OpenRow {
    /// The connection stays open only for its background work: no block (also no ended one) uses it.
    pub fn in_background(&self) -> bool {
        self.live && self.blocks + self.views + self.ended == 0 && self.background.any()
    }
}

/// SSH blocks of one connection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SshInfo {
    /// Name the blocks open the connection with.
    pub name: String,
    /// All blocks on the connection.
    pub blocks: usize,
    /// Of them: blocks whose session has ended.
    pub ended: usize,
}

/// The name a block can open an SSH connection with when no block tells it: the alias, or for
/// a typed target `user@host[:port]`.
pub(crate) fn ssh_target_name(key: &ConnectionKey) -> String {
    if key.name != key.host {
        return key.name.clone();
    }
    let port = if key.port == 22 {
        String::new()
    } else {
        format!(":{}", key.port)
    };
    let host = if key.host.contains(':') {
        format!("[{}]", key.host)
    } else {
        key.host.clone()
    };
    if key.user.is_empty() {
        format!("{host}{port}")
    } else {
        format!("{}@{host}{port}", key.user)
    }
}

/// The open connections: SSH connections that are live or still have blocks (also ended ones,
/// with the reason), WSL distributions with blocks. `wsl`: distribution → (blocks, running).
pub(crate) fn open_rows(
    states: &BTreeMap<ConnectionKey, ConnState>,
    since: &BTreeMap<ConnectionKey, Instant>,
    ssh_blocks: &BTreeMap<ConnectionKey, SshInfo>,
    wsl: &BTreeMap<String, (usize, usize)>,
) -> Vec<OpenRow> {
    let mut keys: Vec<&ConnectionKey> = states.keys().collect();
    keys.extend(ssh_blocks.keys().filter(|k| !states.contains_key(*k)));
    keys.sort();
    let mut out = Vec::new();
    for key in keys {
        let state = states.get(key);
        let info = ssh_blocks.get(key);
        let total = info.map_or(0, |i| i.blocks);
        let live = state.is_some_and(ConnState::is_live);
        if !live && total == 0 {
            continue;
        }
        let name = info.map_or_else(|| ssh_target_name(key), |i| i.name.clone());
        let (status, link) = match state {
            Some(s @ ConnState::Connected) => (crate::conntext::state_text(s), Link::Up),
            Some(s @ (ConnState::Connecting | ConnState::WaitingForInput)) => {
                (crate::conntext::state_text(s), Link::Busy)
            }
            Some(s) => (crate::conntext::state_text(s), Link::Down),
            None => (t::conn::row_not_connected(), Link::Down),
        };
        // Blocks of a connection that is down are all ended, whatever their own state says.
        let ended = if link == Link::Down {
            total
        } else {
            info.map_or(0, |i| i.ended).min(total)
        };
        out.push(OpenRow {
            target: Target::Ssh {
                name: name.clone(),
                key: Some(key.clone()),
            },
            title: name,
            detail: format!("{}@{}:{}", key.user, key.host, key.port),
            status,
            link,
            live,
            blocks: total - ended,
            ended,
            since: since.get(key).copied().filter(|_| live),
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Background::default(),
        });
    }
    for (distro, &(blocks, running)) in wsl {
        if blocks == 0 {
            continue;
        }
        out.push(OpenRow {
            target: Target::Wsl(distro.clone()),
            title: distro.clone(),
            detail: "WSL".to_owned(),
            status: if running > 0 {
                t::conn::row_connected()
            } else {
                t::conn::row_ended()
            },
            link: if running > 0 { Link::Up } else { Link::Down },
            live: running > 0,
            blocks: running.min(blocks),
            ended: blocks.saturating_sub(running),
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Background::default(),
        });
    }
    out
}

/// One durable session in the tree below its connection.
#[derive(Debug, Clone)]
pub(crate) struct SessionRow {
    pub id: String,
    /// The block's title while it is open in one, else the program in the foreground (`top`, `bash`).
    pub title: String,
    /// How long it runs ("for 3 h").
    pub since: Text,
    /// Open in a block of this program.
    pub open: bool,
    /// The program ended; the session is kept until it is closed.
    pub ended: bool,
    /// The user it runs as when not the login user (chip as on the block, attached the same way).
    pub run_as: Option<tangram_layout::RunAs>,
}

impl SessionRow {
    /// The text of the row: "top", or "bash (ended)". The title is data.
    pub fn text(&self) -> Text {
        if self.ended {
            t::conn::session_ended(Text::data(self.title.clone()))
        } else {
            Text::data(self.title.clone())
        }
    }

    /// What a click does: open sessions are jumped to, others get a new block attached.
    pub fn click(&self) -> SessionClick {
        if self.open {
            SessionClick::Jump
        } else {
            SessionClick::Attach
        }
    }

    /// Label of the button that does the click.
    pub fn click_label(&self) -> Text {
        match self.click() {
            SessionClick::Jump => t::conn::btn_to_block(),
            SessionClick::Attach => t::conn::btn_open_block(),
        }
    }
}

/// What clicking a session of the tree does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionClick {
    /// A new block attaches to it.
    Attach,
    /// Go to the block that shows it.
    Jump,
}

/// "for 20 s", "for 5 min", "for 3 h", "for 2 days".
pub(crate) fn since_text(secs: u64) -> Text {
    match secs {
        0..60 => t::conn::since_seconds(secs),
        60..3600 => t::conn::since_minutes(secs / 60),
        3600..86_400 => t::conn::since_hours(secs / 3600),
        _ => t::conn::since_days((secs / 86_400) as usize),
    }
}

/// What the program in a session is called when no block shows it: `-bash` (a login shell) is "bash".
pub(crate) fn program_title(command: &str) -> String {
    let t = command.trim().trim_start_matches('-');
    if t.is_empty() {
        "Shell".to_owned()
    } else {
        t.to_owned()
    }
}

/// One line of the "Offen" list: a connection, or a session below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenItem {
    Conn(usize),
    /// Session `.1` of the connection `.0`.
    Session(usize, usize),
}

/// The key of an SSH row (its tree can be folded).
pub(crate) fn row_key(row: &OpenRow) -> Option<&ConnectionKey> {
    match &row.target {
        Target::Ssh { key: Some(k), .. } => Some(k),
        _ => None,
    }
}

/// The lines of the "Offen" list: each connection followed by its sessions, unless folded.
pub(crate) fn open_items(open: &[OpenRow], folded: &BTreeSet<ConnectionKey>) -> Vec<OpenItem> {
    let mut v = Vec::new();
    for (i, r) in open.iter().enumerate() {
        v.push(OpenItem::Conn(i));
        if row_key(r).is_some_and(|k| folded.contains(k)) {
            continue;
        }
        v.extend((0..r.children.len()).map(|j| OpenItem::Session(i, j)));
    }
    v
}

/// What the selection of the "Offen" list stands on, to find it again when the list changes under it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Anchor {
    pub target: Target,
    pub session: Option<String>,
}

/// "5 s", "3 min 20 s", "2 h 05 min".
pub(crate) fn format_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {:02} s", s / 60, s % 60)
    } else {
        format!("{} h {:02} min", s / 3600, s / 60 % 60)
    }
}

// ----- the list of all connections --------------------------------------------------------------

/// The text of the source chip in the management list.
pub(crate) fn chip_text(source: ConnectionSource) -> Text {
    match source {
        ConnectionSource::SshConfig => t::conn::chip_ssh_config(),
        ConnectionSource::Own => t::conn::chip_own(),
        ConnectionSource::SshConfigWithOverrides => t::conn::chip_ssh_config_own(),
        ConnectionSource::Wsl => t::conn::chip_wsl(),
        ConnectionSource::Local => t::conn::chip_local(),
    }
}

/// One line of the "Verwalten" section.
#[derive(Debug, Clone)]
pub(crate) struct ManageItem {
    pub entry: ConnectionEntry,
    /// Dim text next to the name: target of an SSH host, kind of the others.
    pub detail: Text,
    /// An SSH host with a remembered password: "Passwort gemerkt", "Vergessen".
    pub remembered: bool,
}

impl ManageItem {
    pub fn target(&self) -> Option<Target> {
        match self.entry.kind {
            ConnectionKind::Ssh => Some(Target::Ssh {
                name: self.entry.id.clone(),
                key: None,
            }),
            ConnectionKind::Wsl => Some(Target::Wsl(self.entry.id.clone())),
            ConnectionKind::Local => Some(Target::Local(self.entry.id.clone())),
            ConnectionKind::Rdp => Some(Target::Rdp(self.entry.id.clone())),
        }
    }
}

/// All connections for the "Verwalten" section: local shells, WSL distributions, SSH hosts
/// (`~/.ssh/config` and `connections.toml`) and RDP entries.
pub(crate) fn manage_items(
    shells: &[ShellProfile],
    wsl: &[WslDistribution],
    connections: &Connections,
) -> Vec<ManageItem> {
    tangram_config::all_connections(shells, wsl, connections)
        .into_iter()
        .map(|entry| {
            let detail = match entry.kind {
                ConnectionKind::Ssh => match connections.resolve_ssh(&entry.id) {
                    Ok(h) => {
                        let user = if h.user.is_empty() {
                            String::new()
                        } else {
                            format!("{}@", h.user)
                        };
                        let port = if h.port == 22 {
                            String::new()
                        } else {
                            format!(":{}", h.port)
                        };
                        // User, host and port are data.
                        Text::data(format!("{user}{}{port}", h.hostname))
                    }
                    Err(_) => t::conn::detail_unresolvable(),
                },
                ConnectionKind::Rdp => rdp_detail(
                    connections
                        .rdp()
                        .iter()
                        .find(|r| r.name.eq_ignore_ascii_case(&entry.id)),
                ),
                ConnectionKind::Wsl => t::conn::detail_wsl(),
                ConnectionKind::Local => t::conn::detail_local(),
            };
            ManageItem {
                entry,
                detail,
                remembered: false,
            }
        })
        .collect()
}

/// Detail text of an RDP entry: `RDP · [domain\]user@host[:port]`.
fn rdp_detail(r: Option<&tangram_config::OwnRdp>) -> Text {
    let Some(r) = r else {
        return t::conn::detail_rdp_plain();
    };
    let mut who = String::new();
    if let Some(u) = r.user.as_deref().filter(|u| !u.is_empty()) {
        if let Some(d) = r.domain.as_deref().filter(|d| !d.is_empty()) {
            who.push_str(d);
            who.push('\\');
        }
        who.push_str(u);
        who.push('@');
    }
    let host = r.host.as_deref().unwrap_or("?");
    let port = match r.port {
        Some(p) if p != 3389 => format!(":{p}"),
        _ => String::new(),
    };
    t::conn::detail_rdp(Text::data(format!("{who}{host}{port}")))
}

/// Marks the RDP entries with a remembered password (`has(name)`), like [`mark_remembered`].
pub(crate) fn mark_remembered_rdp(items: &mut [ManageItem], mut has: impl FnMut(&str) -> bool) {
    for it in items.iter_mut() {
        if it.entry.kind == ConnectionKind::Rdp && has(&it.entry.id) {
            it.remembered = true;
            it.detail = t::conn::detail_remembered(it.detail.clone());
        }
    }
}

/// Rows of the "Offen" list for the RDP blocks, per connection: connected when one of its blocks is,
/// connecting while one sets up, else "Getrennt" (the blocks wait for "Verbinden").
pub(crate) fn rdp_rows(rdp: &BTreeMap<String, crate::rdp::RdpInfo>) -> Vec<OpenRow> {
    rdp.iter()
        .filter(|(_, i)| i.blocks > 0)
        .map(|(name, i)| {
            let (status, link) = if i.up > 0 {
                (t::conn::row_connected(), Link::Up)
            } else if i.busy > 0 {
                (t::conn::row_connecting(), Link::Busy)
            } else {
                (t::conn::row_disconnected(), Link::Down)
            };
            let live = i.up + i.busy;
            OpenRow {
                target: Target::Rdp(name.clone()),
                title: name.clone(),
                detail: format!("RDP · {}", i.detail),
                status,
                link,
                live: live > 0,
                blocks: live,
                ended: i.blocks - live,
                since: None,
                children: Vec::new(),
                helper: None,
                views: 0,
                background: Background::default(),
            }
        })
        .collect()
}

/// Marks the SSH hosts whose password is remembered (`has(user, host, port)`) and says so in
/// their detail text.
pub(crate) fn mark_remembered(
    items: &mut [ManageItem],
    connections: &Connections,
    mut has: impl FnMut(&str, &str, u16) -> bool,
) {
    for it in items.iter_mut() {
        if it.entry.kind != ConnectionKind::Ssh {
            continue;
        }
        let Ok(h) = connections.resolve_ssh(&it.entry.id) else {
            continue;
        };
        let p = crate::remote::host_params(&h, None);
        if has(&p.user, &p.hostname, p.port) {
            it.remembered = true;
            it.detail = t::conn::detail_remembered(it.detail.clone());
        }
    }
}

/// Indices of the items matching `filter`: a `#word` is a tag prefix (several: any of them); every other word
/// must occur in the name, the detail, the chip text or a tag (ignoring case).
pub(crate) fn filter_manage(items: &[ManageItem], filter: &str) -> Vec<usize> {
    tags::filter(items, filter, |it| chip_text(it.entry.source).resolve())
}

// ----- the edit form ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldId {
    Name,
    Host,
    User,
    Port,
    Identity,
    ProxyJump,
    Shell,
    Font,
    FontSize,
    Theme,
    /// Named secret with the password, chosen from a list.
    PasswordSecret,
    /// Named secret with the key passphrase, chosen from a list.
    PassphraseSecret,
    /// Remote helper: ask / use / never (`helper`).
    Helper,
    /// Updates of the helper: automatic / ask every time (`helper_update`).
    HelperUpdate,
    /// Durable sessions on / off (`durable`).
    Durable,
    /// When a detached durable session ends (`durable_orphan`).
    DurableOrphan,
    /// Tags of the connection (separated by spaces or commas); a text field with suggestions.
    Tags,
    /// Where new blocks of the connection open (`open_in_tab`): as in the settings / in a tab / beside the active block.
    OpenInTab,
    /// RDP form: Windows domain.
    Domain,
    /// RDP form: the password to remember (masked, empty = unchanged).
    Password,
    /// RDP form: remember the password in the secret store (Ja/Nein).
    Remember,
    /// RDP form: keyboard layout.
    Keyboard,
    /// RDP form: share the text clipboard.
    Clipboard,
    /// RDP form: send the navigation keys to the session.
    NavKeys,
    /// RDP form: keep or forget the pinned server certificate.
    Fingerprint,
    /// RDP form: allow the insecure legacy encryption (RC4 without TLS).
    LegacySecurity,
    /// RDP form: send the user name before TLS (for a connection broker).
    SendUserName,
}

/// Values of the helper fields (language-neutral keys; the labels come from the catalog). The empty
/// value is the default, shown as the placeholder.
const HELPER_USE: &str = "use";
const HELPER_NEVER: &str = "never";

/// Values of the durable fields (empty = default: ask at every new shell).
const DURABLE_ALWAYS: &str = "always";
const DURABLE_NEVER: &str = "never";
const ORPHAN_CHOICES: [(&str, tangram_config::DurableOrphan); 3] = [
    ("never", tangram_config::DurableOrphan::Never),
    ("week", tangram_config::DurableOrphan::Week),
    ("month", tangram_config::DurableOrphan::Month),
];

fn durable_text(v: Option<bool>) -> String {
    match v {
        Some(true) => DURABLE_ALWAYS.to_owned(),
        Some(false) => DURABLE_NEVER.to_owned(),
        None => String::new(),
    }
}

/// `durable` of the entry for the value `key` of the field.
fn durable_of(key: &str) -> Option<bool> {
    match key {
        DURABLE_ALWAYS => Some(true),
        DURABLE_NEVER => Some(false),
        _ => None,
    }
}

fn orphan_text(v: Option<tangram_config::DurableOrphan>) -> String {
    ORPHAN_CHOICES
        .iter()
        .find(|(_, o)| Some(*o) == v)
        .map_or_else(String::new, |(k, _)| (*k).to_owned())
}

fn helper_text(v: Option<bool>) -> String {
    match v {
        Some(true) => HELPER_USE.to_owned(),
        Some(false) => HELPER_NEVER.to_owned(),
        None => String::new(),
    }
}

/// The switch "ask before every update": on = `ask`, off = `auto` (what the file says).
fn update_text(v: Option<tangram_config::HelperUpdate>) -> String {
    switch_text(v.map(|u| u == tangram_config::HelperUpdate::Ask))
}

/// One possible value of a selection field.
#[derive(Debug, Clone)]
pub(crate) struct FieldChoice {
    /// What the field's `value` is when this is chosen (`""` = none: the placeholder is shown).
    pub value: String,
    /// The shown text; `None`: the value itself (a name from the data).
    pub label: Option<Text>,
}

impl FieldChoice {
    /// The empty choice (shown as the placeholder).
    pub fn none() -> Self {
        Self {
            value: String::new(),
            label: None,
        }
    }

    /// A choice with a fixed key and a catalog text.
    pub fn keyed(value: &str, label: Text) -> Self {
        Self {
            value: value.to_owned(),
            label: Some(label),
        }
    }

    /// A choice that is shown as it is (a name from the data).
    pub fn named(value: String) -> Self {
        Self { value, label: None }
    }
}

fn helper_choices() -> Vec<FieldChoice> {
    vec![
        FieldChoice::none(),
        FieldChoice::keyed(HELPER_USE, t::conn::helper_use()),
        FieldChoice::keyed(HELPER_NEVER, t::conn::helper_never()),
    ]
}

fn durable_choices() -> Vec<FieldChoice> {
    vec![
        FieldChoice::none(),
        FieldChoice::keyed(DURABLE_ALWAYS, t::conn::durable_always()),
        FieldChoice::keyed(DURABLE_NEVER, t::conn::durable_never()),
    ]
}

fn orphan_choices() -> Vec<FieldChoice> {
    vec![
        FieldChoice::none(),
        FieldChoice::keyed("never", t::conn::orphan_never()),
        FieldChoice::keyed("week", t::conn::orphan_week()),
        FieldChoice::keyed("month", t::conn::orphan_month()),
    ]
}

/// Values of the field "Neue Blöcke öffnen" (empty = as in the settings).
const OPEN_TAB: &str = "tab";
const OPEN_BESIDE: &str = "beside";

/// The value of the field for `open_in_tab` of the entry.
pub(crate) fn open_in_tab_text(v: Option<tangram_config::OpenInTab>) -> String {
    v.map_or_else(String::new, |o| o.as_str().to_owned())
}

/// `open_in_tab` of the entry for the value of the field.
pub(crate) fn open_in_tab_of(value: &str) -> Option<tangram_config::OpenInTab> {
    match value {
        OPEN_TAB => Some(tangram_config::OpenInTab::Tab),
        OPEN_BESIDE => Some(tangram_config::OpenInTab::Beside),
        _ => None,
    }
}

/// The selection "Neue Blöcke öffnen" of the forms of SSH, RDP and WSL connections.
pub(crate) fn open_in_tab_field(v: Option<tangram_config::OpenInTab>) -> FormField {
    FormField {
        id: FieldId::OpenInTab,
        label: t::conn::label_open_in_tab(),
        value: open_in_tab_text(v),
        placeholder: t::conn::ph_open_in_tab(),
        error: None,
        choices: Some(vec![
            FieldChoice::none(),
            FieldChoice::keyed(OPEN_TAB, t::conn::open_in_tab_tab()),
            FieldChoice::keyed(OPEN_BESIDE, t::conn::open_in_tab_beside()),
        ]),
        switch: None,
    }
}

/// The text field "Tags" (the suggestions come from `EditForm::known_tags`).
pub(crate) fn tags_field(value: String) -> FormField {
    FormField {
        id: FieldId::Tags,
        label: t::conn::label_tags(),
        value,
        placeholder: t::conn::ph_tags(),
        error: None,
        choices: None,
        switch: None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FormField {
    pub id: FieldId,
    pub label: Text,
    pub value: String,
    /// Dim text of an empty field: the value of `~/.ssh/config`, or what applies if empty.
    pub placeholder: Text,
    pub error: Option<Text>,
    /// A selection instead of free text: the possible values (`""` = none). In the app it is an
    /// `inputs::Dropdown` (Up/Down, F4/Alt+Down, type-ahead or a click; Space and Left/Right do nothing, like
    /// a Windows drop-down); `ConnView::key` cycles with Space/Left/Right only without egui focus.
    pub choices: Option<Vec<FieldChoice>>,
    /// A two-valued option shown as a switch: the value when the field is empty. The
    /// field's `value` is `""` (never touched: the key stays as it was), `"1"` (on) or `"0"` (off).
    pub switch: Option<bool>,
}

/// `value` of a switch field that is on / off.
pub(crate) const SWITCH_ON: &str = "1";
pub(crate) const SWITCH_OFF: &str = "0";

impl FormField {
    /// The effective state of a switch field (an untouched one shows its default).
    pub fn switch_on(&self) -> bool {
        match self.value.as_str() {
            SWITCH_ON => true,
            SWITCH_OFF => false,
            _ => self.switch.unwrap_or(false),
        }
    }

    /// The text a choice is shown with: its label, the placeholder for the empty choice, else the value.
    pub fn choice_text(&self, c: &FieldChoice) -> Text {
        match (&c.label, c.value.is_empty()) {
            (Some(l), _) => l.clone(),
            (None, true) => self.placeholder.clone(),
            (None, false) => Text::data(c.value.clone()),
        }
    }

    /// Sets the switch of the field; the value is written from then on.
    pub fn set_switch(&mut self, on: bool) {
        self.value = if on { SWITCH_ON } else { SWITCH_OFF }.to_owned();
        self.error = None;
    }
}

/// Field value of a switch for an optional boolean (`None`: untouched).
pub(crate) fn switch_text(v: Option<bool>) -> String {
    match v {
        Some(true) => SWITCH_ON.to_owned(),
        Some(false) => SWITCH_OFF.to_owned(),
        None => String::new(),
    }
}

/// The optional boolean of a switch field value (`None`: untouched).
pub(crate) fn switch_of(text: &str) -> Option<bool> {
    match text {
        SWITCH_ON => Some(true),
        SWITCH_OFF => Some(false),
        _ => None,
    }
}

/// Placeholder of an empty secret selection.
fn no_secret() -> Text {
    t::conn::ph_no_secret()
}

/// What a key or click in the form wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormOutcome {
    Save,
    Cancel,
}

/// What the validation needs to know.
#[derive(Debug, Clone, Default)]
pub(crate) struct ValidateCtx {
    /// Names of the own entries (`connections.toml`).
    pub own_names: Vec<String>,
    /// Names of the colour schemes.
    pub themes: Vec<String>,
    /// Names of the own RDP entries (`connections.toml`).
    pub rdp_names: Vec<String>,
}

/// The form to create or change an own SSH connection (or the deviations for a host of
/// `~/.ssh/config`).
#[derive(Debug, Clone)]
pub(crate) struct EditForm {
    pub title: Text,
    /// Name of the entry being changed; `None`: a new one.
    pub original: Option<String>,
    /// Where the entry comes from (`None`: new).
    pub source: Option<ConnectionSource>,
    /// The entry before editing: fields without a form field are kept.
    base: OwnSsh,
    pub fields: Vec<FormField>,
    /// Keyboard position: the fields, then "Speichern" and "Abbrechen".
    pub cursor: usize,
    /// Shown in red above the buttons (e.g. the file could not be written).
    pub error: Option<Text>,
    /// Scroll offset of the field rows in pixels (wheel, scroll bar, keyboard focus).
    pub scroll_y: f32,
    /// Keyboard position the rows were last scrolled to (the focused row is brought into view
    /// when `cursor` differs).
    pub scrolled_to: Option<usize>,
    /// Set for the form of an RDP connection (`rdp_form.rs`); `base` is unused then.
    pub rdp: Option<rdp_form::RdpMeta>,
    /// Set for the form of a WSL distribution (its name): only the tags can be changed.
    pub wsl: Option<String>,
    /// The tags in use: suggestions for the field "Tags".
    pub known_tags: Vec<String>,
}

impl Drop for EditForm {
    /// The typed RDP password does not stay in memory after the form is closed.
    fn drop(&mut self) {
        use zeroize::Zeroize;
        for f in &mut self.fields {
            if f.id == FieldId::Password {
                f.value.zeroize();
            }
        }
    }
}

const NAME_FORBIDDEN: &[char] = &['*', '?', '!', ','];

impl EditForm {
    fn fields(values: [(FieldId, Text, String, Text); 12]) -> Vec<FormField> {
        let mut out: Vec<FormField> = values
            .into_iter()
            .map(|(id, label, value, placeholder)| {
                let choice = matches!(
                    id,
                    FieldId::PasswordSecret | FieldId::PassphraseSecret | FieldId::Theme
                );
                FormField {
                    id,
                    label,
                    choices: choice.then(|| vec![FieldChoice::none()]),
                    switch: None,
                    value,
                    placeholder,
                    error: None,
                }
            })
            .collect();
        out.insert(1, tags_field(String::new()));
        // The helper settings, from `base` via `with_helper`.
        out.push(FormField {
            id: FieldId::Helper,
            label: t::conn::label_helper(),
            value: String::new(),
            placeholder: t::conn::ph_helper_ask(),
            error: None,
            choices: Some(helper_choices()),
            switch: None,
        });
        out.push(FormField {
            id: FieldId::HelperUpdate,
            label: t::conn::label_helper_update(),
            value: String::new(),
            placeholder: t::conn::ph_helper_update(),
            error: None,
            choices: None,
            switch: Some(false),
        });
        out.push(FormField {
            id: FieldId::Durable,
            label: t::conn::label_durable(),
            value: String::new(),
            placeholder: t::conn::ph_durable_ask(),
            error: None,
            choices: Some(durable_choices()),
            switch: None,
        });
        out.push(FormField {
            id: FieldId::DurableOrphan,
            label: t::conn::label_orphan(),
            value: String::new(),
            placeholder: t::conn::ph_orphan_day(),
            error: None,
            choices: Some(orphan_choices()),
            switch: None,
        });
        out.push(open_in_tab_field(None));
        out
    }

    /// The tags in use, offered while typing the tags.
    pub fn with_tags(mut self, known: Vec<String>) -> Self {
        self.known_tags = known;
        self
    }

    /// The suggestions for the tag typed last.
    pub fn tag_suggestions(&self) -> Vec<String> {
        tangram_config::tag_suggestions(&self.known_tags, self.value(FieldId::Tags), 6)
    }

    /// The form of a WSL distribution: its name (fixed) and its tags.
    pub fn edit_wsl(
        entry: &ConnectionEntry,
        open_in_tab: Option<tangram_config::OpenInTab>,
    ) -> Self {
        let name = Text::data(entry.name.clone());
        Self {
            title: t::conn::title_edit(name),
            original: Some(entry.id.clone()),
            source: Some(ConnectionSource::Wsl),
            base: OwnSsh::default(),
            fields: vec![
                FormField {
                    id: FieldId::Name,
                    label: t::conn::label_name(),
                    value: entry.id.clone(),
                    placeholder: Text::data(String::new()),
                    error: None,
                    choices: None,
                    switch: None,
                },
                tags_field(tangram_config::tags_text(&entry.tags)),
                open_in_tab_field(open_in_tab),
            ],
            cursor: 1,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            rdp: None,
            wsl: Some(entry.id.clone()),
            known_tags: Vec::new(),
        }
    }

    /// Shows the helper settings of `base` in their fields.
    fn with_helper(mut self) -> Self {
        let (h, u) = (
            helper_text(self.base.helper),
            update_text(self.base.helper_update),
        );
        let (d, o) = (
            durable_text(self.base.durable),
            orphan_text(self.base.durable_orphan),
        );
        for f in &mut self.fields {
            match f.id {
                FieldId::Helper => f.value.clone_from(&h),
                FieldId::HelperUpdate => f.value.clone_from(&u),
                FieldId::Durable => f.value.clone_from(&d),
                FieldId::DurableOrphan => f.value.clone_from(&o),
                FieldId::Tags => f.value = tangram_config::tags_text(&self.base.tags),
                FieldId::OpenInTab => f.value = open_in_tab_text(self.base.open_in_tab),
                _ => {}
            }
        }
        self
    }

    /// Fills the secret selections with the names of the named secrets. A name the entry
    /// refers to that no longer exists stays selectable (and is marked).
    pub fn with_secrets(mut self, names: &[String]) -> Self {
        for f in &mut self.fields {
            if !matches!(f.id, FieldId::PasswordSecret | FieldId::PassphraseSecret) {
                continue;
            }
            let Some(choices) = &mut f.choices else {
                continue;
            };
            *choices = std::iter::once(FieldChoice::none())
                .chain(names.iter().cloned().map(FieldChoice::named))
                .collect();
            f.placeholder = if names.is_empty() {
                t::conn::ph_no_secrets_yet()
            } else {
                no_secret()
            };
            if !f.value.is_empty() && !names.contains(&f.value) {
                choices.push(FieldChoice::named(f.value.clone()));
                f.error = Some(t::conn::err_secret_missing(Text::data(f.value.clone())));
            }
        }
        self
    }

    /// Fills the selection of the terminal colour scheme with the names of all schemes. The
    /// first choice is empty and means "Standard" (the global scheme). A scheme the entry
    /// names that no longer exists (deleted, renamed) counts as "Standard", without an error;
    /// saving the entry then drops the stale name.
    pub fn with_themes(mut self, names: &[String]) -> Self {
        for f in &mut self.fields {
            if f.id != FieldId::Theme {
                continue;
            }
            f.choices = Some(
                std::iter::once(FieldChoice::none())
                    .chain(names.iter().cloned().map(FieldChoice::named))
                    .collect(),
            );
            f.placeholder = t::conn::ph_theme_default();
            if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(&f.value)) {
                f.value.clone_from(n);
            } else {
                f.value.clear();
            }
        }
        self
    }

    /// Goes to the next (previous) value of selection field `i`.
    pub fn cycle(&mut self, i: usize, forward: bool) {
        let Some(f) = self.fields.get_mut(i) else {
            return;
        };
        if f.switch.is_some() {
            let on = f.switch_on();
            f.set_switch(!on);
            return;
        }
        let Some(choices) = &f.choices else {
            return;
        };
        let n = choices.len();
        if n == 0 {
            return;
        }
        let at = choices.iter().position(|c| c.value == f.value).unwrap_or(0);
        let next = if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        };
        f.value = choices[next].value.clone();
        f.error = None;
    }

    /// Whether the focused field is a selection.
    fn on_choice(&self) -> Option<usize> {
        self.fields
            .get(self.cursor)
            .is_some_and(|f| f.choices.is_some() || f.switch.is_some())
            .then_some(self.cursor)
    }

    /// A new, empty own connection.
    pub fn new_entry() -> Self {
        let f = |id, label, ph| (id, label, String::new(), ph);
        Self {
            title: t::conn::title_new_ssh(),
            original: None,
            source: None,
            base: OwnSsh::default(),
            fields: Self::fields([
                f(FieldId::Name, t::conn::label_name(), t::conn::ph_name_ssh()),
                f(FieldId::Host, t::conn::label_host(), t::conn::ph_host()),
                f(FieldId::User, t::conn::label_user(), t::conn::ph_user()),
                f(FieldId::Port, t::conn::label_port(), Text::data("22")),
                f(
                    FieldId::Identity,
                    t::conn::label_identity(),
                    t::conn::ph_identity(),
                ),
                f(
                    FieldId::ProxyJump,
                    t::conn::label_proxy_jump(),
                    t::conn::ph_proxy_jump(),
                ),
                f(FieldId::Shell, t::conn::label_shell(), t::conn::ph_shell()),
                f(FieldId::Font, t::conn::label_font(), t::conn::ph_font()),
                f(
                    FieldId::FontSize,
                    t::conn::label_font_size(),
                    t::conn::ph_font_size(),
                ),
                f(
                    FieldId::Theme,
                    t::conn::label_theme(),
                    t::conn::ph_default(),
                ),
                f(
                    FieldId::PasswordSecret,
                    t::conn::label_password_secret(),
                    no_secret(),
                ),
                f(
                    FieldId::PassphraseSecret,
                    t::conn::label_passphrase_secret(),
                    no_secret(),
                ),
            ]),
            cursor: 0,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            rdp: None,
            wsl: None,
            known_tags: Vec::new(),
        }
    }

    /// Edits an SSH entry of the list: an own one, or a host of `~/.ssh/config` (then the
    /// fields hold the deviations; its values are the placeholders).
    pub fn edit(entry: &ConnectionEntry, connections: &Connections) -> Self {
        let own = connections.own.find_ssh(&entry.id).cloned();
        let base = own.unwrap_or_else(|| OwnSsh {
            name: entry.id.clone(),
            ..OwnSsh::default()
        });
        let from_config = entry.source != ConnectionSource::Own;
        // The values of ~/.ssh/config alone (without the deviations stored here).
        let (mut ph_host, mut ph_user, mut ph_port, mut ph_key, mut ph_jump) = (
            t::conn::ph_host(),
            t::conn::ph_user(),
            Text::data("22"),
            t::conn::ph_identity(),
            t::conn::ph_proxy_jump(),
        );
        if from_config {
            let mut plain = connections.clone();
            plain.own = tangram_config::OwnConnections::default();
            if let Ok(h) = plain.resolve_ssh(&entry.id) {
                ph_host = Text::data(h.hostname.clone());
                if !h.user.is_empty() {
                    ph_user = Text::data(h.user.clone());
                }
                ph_port = Text::data(h.port.to_string());
                if let Some(k) = h.identity_files.first() {
                    ph_key = Text::data(k.display().to_string());
                }
            }
            if let Some(j) = plain
                .ssh_config
                .lookup(&entry.id)
                .first_value("proxyjump")
                .filter(|j| !j.eq_ignore_ascii_case("none"))
            {
                ph_jump = Text::data(j.to_owned());
            }
        }
        let v = |o: &Option<String>| o.clone().unwrap_or_default();
        let f = |id, label, value: String, ph: Text| (id, label, value, ph);
        let name = Text::data(entry.name.clone());
        let mut form = Self {
            title: match entry.source {
                ConnectionSource::Own => t::conn::title_edit(name),
                _ => t::conn::title_overrides(name),
            },
            original: Some(entry.id.clone()),
            source: Some(entry.source),
            fields: Self::fields([
                f(
                    FieldId::Name,
                    t::conn::label_name(),
                    entry.id.clone(),
                    Text::data(String::new()),
                ),
                f(FieldId::Host, t::conn::label_host(), v(&base.host), ph_host),
                f(FieldId::User, t::conn::label_user(), v(&base.user), ph_user),
                f(
                    FieldId::Port,
                    t::conn::label_port(),
                    base.port.map(|p| p.to_string()).unwrap_or_default(),
                    ph_port,
                ),
                f(
                    FieldId::Identity,
                    t::conn::label_identity(),
                    v(&base.identity_file),
                    ph_key,
                ),
                f(
                    FieldId::ProxyJump,
                    t::conn::label_proxy_jump(),
                    v(&base.proxy_jump),
                    ph_jump,
                ),
                f(
                    FieldId::Shell,
                    t::conn::label_shell(),
                    v(&base.shell),
                    t::conn::ph_shell(),
                ),
                f(
                    FieldId::Font,
                    t::conn::label_font(),
                    v(&base.font_family),
                    t::conn::ph_font(),
                ),
                f(
                    FieldId::FontSize,
                    t::conn::label_font_size(),
                    base.font_size.map(|s| s.to_string()).unwrap_or_default(),
                    t::conn::ph_font_size(),
                ),
                f(
                    FieldId::Theme,
                    t::conn::label_theme(),
                    v(&base.theme),
                    t::conn::ph_default(),
                ),
                f(
                    FieldId::PasswordSecret,
                    t::conn::label_password_secret(),
                    v(&base.password_secret),
                    no_secret(),
                ),
                f(
                    FieldId::PassphraseSecret,
                    t::conn::label_passphrase_secret(),
                    v(&base.passphrase_secret),
                    no_secret(),
                ),
            ]),
            base,
            cursor: 1,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            rdp: None,
            wsl: None,
            known_tags: Vec::new(),
        }
        .with_helper();
        if !form.name_locked() {
            form.cursor = 0;
        }
        form
    }

    /// The name of an entry from `~/.ssh/config` cannot be changed.
    pub fn name_locked(&self) -> bool {
        matches!(
            self.source,
            Some(
                ConnectionSource::SshConfig
                    | ConnectionSource::SshConfigWithOverrides
                    | ConnectionSource::Wsl
            )
        )
    }

    pub fn value(&self, id: FieldId) -> &str {
        self.fields
            .iter()
            .find(|f| f.id == id)
            .map_or("", |f| f.value.trim())
    }

    /// Index of the "Speichern" position (the "Abbrechen" position follows).
    pub fn save_position(&self) -> usize {
        self.fields.len()
    }

    fn positions(&self) -> usize {
        self.fields.len() + 2
    }

    fn step(&mut self, forward: bool) {
        let n = self.positions();
        for _ in 0..n {
            self.cursor = if forward {
                (self.cursor + 1) % n
            } else {
                (self.cursor + n - 1) % n
            };
            if !(self.name_locked() && self.cursor == 0) {
                return;
            }
        }
    }

    fn editable(&self) -> Option<usize> {
        let i = self.cursor;
        (i < self.fields.len()
            && self.fields[i].choices.is_none()
            && self.fields[i].switch.is_none()
            && !(self.fields[i].id == FieldId::Name && self.name_locked()))
        .then_some(i)
    }

    /// Typed or pasted text into the focused field.
    pub fn text(&mut self, text: &str) {
        let Some(i) = self.editable() else {
            return;
        };
        let digits_only = self.fields[i].id == FieldId::Port;
        let f = &mut self.fields[i];
        f.value.extend(
            text.chars()
                .filter(|c| !c.is_control() && (!digits_only || c.is_ascii_digit())),
        );
        f.error = None;
    }

    /// A key press. Returns what to do with the form, if anything.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> Option<FormOutcome> {
        let on_buttons = self.cursor >= self.fields.len();
        match key {
            egui::Key::Escape => return Some(FormOutcome::Cancel),
            egui::Key::Space | egui::Key::ArrowRight if self.on_choice().is_some() => {
                self.cycle(self.cursor, true);
            }
            egui::Key::ArrowLeft if self.on_choice().is_some() => self.cycle(self.cursor, false),
            egui::Key::Backspace if self.on_choice().is_some() => {
                let f = &mut self.fields[self.cursor];
                f.value.clear();
                f.error = None;
            }
            egui::Key::Tab => self.step(!mods.shift),
            egui::Key::ArrowDown => self.step(true),
            egui::Key::ArrowUp => self.step(false),
            egui::Key::ArrowLeft | egui::Key::ArrowRight if on_buttons => {
                self.cursor = if self.cursor == self.save_position() {
                    self.save_position() + 1
                } else {
                    self.save_position()
                };
            }
            egui::Key::Enter => {
                if self.cursor == self.save_position() {
                    return Some(FormOutcome::Save);
                }
                if self.cursor == self.save_position() + 1 {
                    return Some(FormOutcome::Cancel);
                }
                if self.cursor + 1 == self.fields.len() {
                    return Some(FormOutcome::Save);
                }
                self.step(true);
            }
            // Space and Backspace in a text field are egui's.
            _ => {}
        }
        None
    }

    /// Checks the fields; on success the entry to write. Errors go into the fields (the
    /// keyboard moves to the first one).
    pub fn validate(&mut self, cx: &ValidateCtx) -> Option<OwnSsh> {
        for f in &mut self.fields {
            f.error = None;
        }
        self.error = None;
        let mut errors: Vec<(FieldId, Text)> = Vec::new();
        let name = self.value(FieldId::Name).to_owned();
        if name.is_empty() {
            errors.push((FieldId::Name, t::conn::err_name_missing()));
        } else if name.chars().any(|c| c.is_whitespace() || c.is_control())
            || name.contains(NAME_FORBIDDEN)
        {
            errors.push((FieldId::Name, t::conn::err_name_chars()));
        } else {
            let renamed = self
                .original
                .as_ref()
                .is_none_or(|o| !o.eq_ignore_ascii_case(&name));
            if renamed && cx.own_names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                errors.push((FieldId::Name, t::conn::err_name_taken()));
            }
        }
        let host = self.value(FieldId::Host).to_owned();
        if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            errors.push((FieldId::Host, t::conn::err_host_spaces()));
        }
        let user = self.value(FieldId::User).to_owned();
        if user.chars().any(|c| c.is_whitespace() || c.is_control()) || user.contains('@') {
            errors.push((FieldId::User, t::conn::err_user_chars()));
        }
        let size_text = self.value(FieldId::FontSize).replace(',', ".");
        let mut font_size = None;
        if !size_text.is_empty() {
            match size_text.parse::<f64>() {
                Ok(s) if s.is_finite() && (4.0..=200.0).contains(&s) => font_size = Some(s),
                _ => errors.push((FieldId::FontSize, t::conn::err_font_size())),
            }
        }
        let port_text = self.value(FieldId::Port).to_owned();
        let mut port = None;
        if !port_text.is_empty() {
            match port_text.parse::<u16>() {
                Ok(p) if p >= 1 => port = Some(p),
                _ => errors.push((FieldId::Port, t::conn::err_port())),
            }
        }
        let theme = self.value(FieldId::Theme).to_owned();
        if !theme.is_empty() && !cx.themes.iter().any(|t| t.eq_ignore_ascii_case(&theme)) {
            errors.push((
                FieldId::Theme,
                t::conn::err_theme_unknown(Text::data(theme.clone())),
            ));
        }
        for (id, e) in &errors {
            if let Some(f) = self.fields.iter_mut().find(|f| f.id == *id) {
                f.error = Some(e.clone());
            }
        }
        if let Some((id, _)) = errors.first() {
            if let Some(i) = self.fields.iter().position(|f| f.id == *id) {
                self.cursor = i;
            }
            return None;
        }
        let opt = |id| {
            let v = self.value(id);
            (!v.is_empty()).then(|| v.to_owned())
        };
        Some(OwnSsh {
            name,
            host: opt(FieldId::Host),
            user: opt(FieldId::User),
            port,
            identity_file: opt(FieldId::Identity),
            proxy_jump: opt(FieldId::ProxyJump),
            shell: opt(FieldId::Shell),
            font_family: opt(FieldId::Font),
            font_size,
            theme: opt(FieldId::Theme),
            password_secret: opt(FieldId::PasswordSecret),
            passphrase_secret: opt(FieldId::PassphraseSecret),
            helper: match self.value(FieldId::Helper) {
                HELPER_USE => Some(true),
                HELPER_NEVER => Some(false),
                _ => None,
            },
            helper_update: switch_of(self.value(FieldId::HelperUpdate)).map(|ask| {
                if ask {
                    tangram_config::HelperUpdate::Ask
                } else {
                    tangram_config::HelperUpdate::Auto
                }
            }),
            durable: durable_of(self.value(FieldId::Durable)),
            open_in_tab: open_in_tab_of(self.value(FieldId::OpenInTab)),
            tags: tangram_config::normalize_tags(self.value(FieldId::Tags)),
            durable_orphan: ORPHAN_CHOICES
                .iter()
                .find(|(t, _)| *t == self.value(FieldId::DurableOrphan))
                .map(|(_, o)| *o),
            ..self.base.clone()
        })
    }
}

/// Whether an entry only repeats `~/.ssh/config` (nothing set): it is then removed instead of
/// written.
pub(crate) fn is_empty_override(e: &OwnSsh) -> bool {
    *e == OwnSsh {
        name: e.name.clone(),
        ..OwnSsh::default()
    }
}

// ----- confirmation -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConfirmKind {
    /// Delete the own entry of this name.
    Delete(String),
    /// Remove the deviations stored for this host of `~/.ssh/config`.
    RemoveOverrides(String),
    /// Delete the own RDP entry of this name.
    DeleteRdp(String),
    /// End a durable session.
    EndSession {
        name: String,
        key: ConnectionKey,
        id: String,
    },
    /// Remove the helper from a target.
    RemoveHelper {
        name: String,
        key: ConnectionKey,
        mode: RemoveMode,
    },
    /// End all durable sessions on a target.
    EndAll { name: String, key: ConnectionKey },
    /// Update the helper of a target (another version is installed), then do `purpose`.
    UpdateHelper {
        name: String,
        key: ConnectionKey,
        purpose: Purpose,
    },
    /// Open all connections of a big tag.
    OpenAll { targets: Vec<Target> },
}

/// How the helper is removed after the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoveMode {
    /// No durable session runs: removed only if that is still so (asked again on the target).
    IfIdle,
    /// Sessions run: all of them are ended first.
    EndAll,
    /// Whether sessions run is not known (the helper does not start): sessions that run end with it.
    Force,
}

/// A question in the block (buttons: the action, "Abbrechen"; "Abbrechen" is the default).
#[derive(Debug, Clone)]
pub(crate) struct Confirm {
    pub kind: ConfirmKind,
    pub text: Text,
    pub ok_label: Text,
    /// 0 = the action, 1 = "Abbrechen".
    pub cursor: usize,
}

impl Confirm {
    pub fn delete(name: &str) -> Self {
        Self {
            kind: ConfirmKind::Delete(name.to_owned()),
            text: t::conn::confirm_delete(t::conn::btn_cancel(), Text::data(name.to_owned())),
            ok_label: t::conn::btn_delete(),
            cursor: 1,
        }
    }

    pub fn delete_rdp(name: &str, remembered: bool) -> Self {
        let name_text = Text::data(name.to_owned());
        Self {
            kind: ConfirmKind::DeleteRdp(name.to_owned()),
            text: if remembered {
                t::conn::confirm_delete_rdp_remembered(t::conn::btn_cancel(), name_text)
            } else {
                t::conn::confirm_delete_rdp(t::conn::btn_cancel(), name_text)
            },
            ok_label: t::conn::btn_delete(),
            cursor: 1,
        }
    }

    pub fn remove_overrides(name: &str) -> Self {
        Self {
            kind: ConfirmKind::RemoveOverrides(name.to_owned()),
            text: t::conn::confirm_remove_overrides(
                t::conn::btn_cancel(),
                Text::data(name.to_owned()),
            ),
            ok_label: t::conn::btn_remove_overrides(),
            cursor: 1,
        }
    }

    /// The question before ending the durable session `id` (shown as `title`) on `name`.
    pub fn end_session(name: &str, key: &ConnectionKey, id: &str, title: Text) -> Self {
        Self {
            kind: ConfirmKind::EndSession {
                name: name.to_owned(),
                key: key.clone(),
                id: id.to_owned(),
            },
            text: t::conn::confirm_end_session(
                t::conn::btn_cancel(),
                Text::data(name.to_owned()),
                title,
            ),
            ok_label: t::conn::btn_end(),
            cursor: 1,
        }
    }

    /// The question before removing the helper from `name`; `sessions`: the titles of the running durable
    /// sessions (`None`: not known). The helper is only removed while no session runs: with sessions the
    /// question offers to end them all first.
    pub fn remove_helper(
        name: &str,
        key: &ConnectionKey,
        dir: &str,
        sessions: Option<&[String]>,
    ) -> Self {
        let (running, mode) = match sessions {
            Some([]) => (t::conn::running_none(), RemoveMode::IfIdle),
            Some(titles) => {
                return Self {
                    kind: ConfirmKind::RemoveHelper {
                        name: name.to_owned(),
                        key: key.clone(),
                        mode: RemoveMode::EndAll,
                    },
                    text: t::conn::confirm_remove_busy(
                        titles.len(),
                        t::conn::btn_cancel(),
                        Text::data(dir.to_owned()),
                        Text::data(name.to_owned()),
                        Text::data(titles.join(", ")),
                    ),
                    ok_label: t::conn::btn_end_all_remove(),
                    cursor: 1,
                };
            }
            None => (t::conn::running_unknown(), RemoveMode::Force),
        };
        Self {
            kind: ConfirmKind::RemoveHelper {
                name: name.to_owned(),
                key: key.clone(),
                mode,
            },
            text: t::conn::confirm_remove_helper(
                Text::data(dir.to_owned()),
                Text::data(name.to_owned()),
                running,
            ),
            ok_label: t::conn::btn_remove(),
            cursor: 1,
        }
    }

    /// The question before ending all `n` durable sessions on `name`.
    pub fn end_all(name: &str, key: &ConnectionKey, n: usize) -> Self {
        Self {
            kind: ConfirmKind::EndAll {
                name: name.to_owned(),
                key: key.clone(),
            },
            text: t::conn::confirm_end_all(n, t::conn::btn_cancel(), Text::data(name.to_owned())),
            ok_label: t::conn::btn_end_all(),
            cursor: 1,
        }
    }

    /// Another version of the helper is installed on `name`: update it (then `purpose` goes on)?
    pub fn update_helper(name: &str, key: &ConnectionKey, purpose: Purpose) -> Self {
        Self {
            kind: ConfirmKind::UpdateHelper {
                name: name.to_owned(),
                key: key.clone(),
                purpose,
            },
            text: t::conn::confirm_update_helper(
                t::conn::btn_cancel(),
                Text::data(name.to_owned()),
            ),
            ok_label: t::conn::btn_update(),
            cursor: 1,
        }
    }

    /// The question before opening `targets` (many) with `tag` at once.
    pub fn open_tag(tag: &str, targets: Vec<Target>) -> Self {
        Self {
            text: t::conn::confirm_open_tag(
                targets.len(),
                t::conn::btn_cancel(),
                Text::data(tag.to_owned()),
            ),
            kind: ConfirmKind::OpenAll { targets },
            ok_label: t::conn::btn_open_all(),
            cursor: 1,
        }
    }

    /// `Some(true)`: do it, `Some(false)`: cancel.
    pub fn key(&mut self, key: egui::Key) -> Option<bool> {
        match key {
            egui::Key::Escape => return Some(false),
            egui::Key::Tab
            | egui::Key::ArrowLeft
            | egui::Key::ArrowRight
            | egui::Key::ArrowUp
            | egui::Key::ArrowDown => self.cursor = 1 - self.cursor,
            egui::Key::Enter | egui::Key::Space => return Some(self.cursor == 0),
            _ => {}
        }
        None
    }
}

// ----- the block's state ------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Open,
    Manage,
    /// The secrets used for the login: the same content as settings -> Geheimnisse.
    Secrets,
}

impl Section {
    /// The section left (`false`) or right (`true`) of this one; `secrets`: the tab "Geheimnisse" exists.
    fn neighbour(self, forward: bool, secrets: bool) -> Section {
        match (self, forward) {
            (Section::Open, true) => Section::Manage,
            (Section::Manage, true) if secrets => Section::Secrets,
            (Section::Manage, false) => Section::Open,
            (Section::Secrets, false) => Section::Manage,
            (s, _) => s,
        }
    }
}

/// Where the keyboard is in the lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    List,
    /// The button of the section's row at this index.
    Buttons(usize),
}

/// What a button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BtnAct {
    OpenBlock,
    Reconnect,
    Disconnect,
    DisconnectAll,
    New,
    Edit,
    Connect,
    Delete,
    RemoveOverrides,
    /// Forget the remembered password of the selected SSH host or RDP connection.
    ForgetPassword,
    /// A new RDP connection.
    NewRdp,
    /// Open all connections of the selected tag.
    OpenAll,
    /// Fold or unfold the selected tag.
    ToggleTag,
    /// Open the selected session in a new block, or go to its block.
    SessionOpen,
    /// End the selected session (asks first).
    SessionEnd,
    /// Cancel the background work of the selected connection: its transfers, else the installation of its helper.
    CancelBackground,
    /// All blocks of the window onto tabs, one per connection ("Verbindungen auf Tabs verteilen").
    Spread,
}

#[derive(Debug, Clone)]
pub(crate) struct Btn {
    /// Text of the button.
    pub label: Text,
    pub act: BtnAct,
    pub enabled: bool,
    pub danger: bool,
}

/// The data the lists show this frame.
pub(crate) struct ListCtx<'a> {
    pub open: &'a [OpenRow],
    pub manage: &'a [ManageItem],
    /// Indices into `manage` that match the search.
    pub visible: &'a [usize],
    pub validate: &'a ValidateCtx,
    pub connections: &'a Connections,
    /// Names of the named secrets (for the selections of the form).
    pub secret_names: &'a [String],
    /// `rdp_known_hosts.toml` (read when an RDP entry is edited, to offer "forget fingerprint").
    pub rdp_known_hosts: &'a std::path::Path,
    /// RDP entries whose next connection attempt uses a password typed without "merken".
    pub rdp_one_shot_passwords: &'a [String],
    /// The window of the view holds a block: "Verbindungen auf Tabs verteilen" is offered.
    pub spread: bool,
}

impl ListCtx<'_> {
    /// The tags in use (suggestions of the form).
    pub fn tags(&self) -> Vec<String> {
        tags::known_tags(self.manage)
    }
}

/// What the app has to do after an input in the block.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConnCmd {
    /// A new block with this connection.
    OpenBlock(Target),
    Reconnect(Target),
    Disconnect(Target),
    DisconnectAll,
    /// All blocks of the block's window (detached ones too) onto tabs, one per connection.
    Spread,
    /// Write the entry; `original` is the name before (rename), `remove`: write nothing but
    /// remove the entry (it only repeats `~/.ssh/config`).
    Save {
        entry: Box<OwnSsh>,
        original: Option<String>,
        remove: bool,
    },
    Delete(String),
    RemoveOverrides(String),
    /// Forget the remembered password of this SSH host (entry id).
    ForgetPassword(String),
    /// Write the own RDP entry: with the change of the remembered password and the pin to
    /// delete; `original` is the name before (rename).
    SaveRdp {
        entry: Box<tangram_config::OwnRdp>,
        original: Option<String>,
        password: crate::rdpcred::PasswordChange,
        /// The password for the next connection attempt only (memory only).
        one_shot: crate::rdpcred::OneShotChange,
        forget_pin: Option<(String, u16)>,
    },
    /// Delete the own RDP entry (with its remembered password).
    DeleteRdp(String),
    /// Forget the remembered password of this RDP connection.
    ForgetRdpPassword(String),
    /// The list of WSL distributions should be read again.
    RefreshWsl,
    /// A click on a session of the tree: a new block attaches, or the block that shows it comes forward.
    SessionOpen {
        name: String,
        key: ConnectionKey,
        id: String,
    },
    /// "Beenden" of a session (after the question).
    SessionEnd {
        name: String,
        key: ConnectionKey,
        id: String,
    },
    /// An entry of the menu of an SSH connection ("Dauerhafte Sitzungen anzeigen", "Alle beenden …", "Helfer
    /// entfernen …"): the program connects if needed, asks the helper for the sessions, then shows them or
    /// asks. `key`: `None` for an entry of "Verwalten" (found from the name).
    Survey {
        name: String,
        key: Option<ConnectionKey>,
        purpose: Purpose,
    },
    /// The answer to the question before removing the helper.
    RemoveHelperNow {
        name: String,
        key: ConnectionKey,
        mode: RemoveMode,
    },
    /// The answer "Alle beenden".
    EndAllNow {
        name: String,
        key: ConnectionKey,
    },
    /// The answer "Aktualisieren": install the current helper, then go on with `purpose`.
    UpdateHelperNow {
        name: String,
        key: ConnectionKey,
        purpose: Purpose,
    },
    /// Cancel the transfers on the connection; with none, the installation of its helper (by disconnecting: no
    /// block uses the connection).
    CancelBackground(ConnectionKey),
    /// "Alle öffnen" on a tag (after the question for a big tag): ask for the tab, then open one block per
    /// target.
    OpenAll {
        targets: Vec<Target>,
    },
    /// Write the tags and `open_in_tab` of WSL distribution `name`.
    SaveWsl {
        name: String,
        tags: Vec<String>,
        open_in_tab: Option<tangram_config::OpenInTab>,
    },
    /// The tab chosen in a detached connections block for what opens.
    OpenIn {
        what: OpenWhat,
        dest: TabDest,
    },
}

/// State of one connections block.
#[derive(Debug, Clone)]
pub(crate) struct ConnView {
    pub section: Section,
    pub open_sel: usize,
    pub manage_sel: usize,
    pub search: String,
    pub focus: Focus,
    pub form: Option<EditForm>,
    pub confirm: Option<Confirm>,
    /// WSL distributions, read when the block is first shown and when "Verwalten" is chosen.
    pub wsl: Option<Vec<WslDistribution>>,
    /// First visible row of the lists.
    pub scroll: [usize; 3],
    /// Shown below the list (e.g. "Saved"); `true`: an error.
    pub info: Option<(Text, bool)>,
    /// Scroll the lists so that the selection is visible (set by keys).
    pub reveal: bool,
    /// Connections whose tree of sessions is folded.
    pub folded: BTreeSet<ConnectionKey>,
    /// Tag sections of "Verwalten" that are folded (by [`fold_key`]).
    pub folded_tags: BTreeSet<String>,
    /// What the selection of "Offen" stands on (found again when the list changes).
    pub anchor: Option<Anchor>,
    /// The choice of the tab for a new block (detached block).
    pub tab_choice: Option<TabChoice>,
    /// No tab "Geheimnisse" (the view inside the settings section has the secrets next to it).
    pub no_secrets_tab: bool,
    /// The list of the durable sessions of one connection ("Dauerhafte Sitzungen anzeigen").
    pub sessions: Option<SessionsPanel>,
}

impl Default for ConnView {
    fn default() -> Self {
        Self {
            section: Section::Open,
            open_sel: 0,
            manage_sel: 0,
            search: String::new(),
            focus: Focus::List,
            form: None,
            confirm: None,
            wsl: None,
            scroll: [0, 0, 0],
            info: None,
            reveal: false,
            folded: BTreeSet::new(),
            folded_tags: BTreeSet::new(),
            anchor: None,
            tab_choice: None,
            no_secrets_tab: false,
            sessions: None,
        }
    }
}

impl ConnView {
    /// The lines of "Offen": connections with their sessions.
    pub fn items(&self, cx: &ListCtx) -> Vec<OpenItem> {
        open_items(cx.open, &self.folded)
    }

    pub fn len(&self, cx: &ListCtx) -> usize {
        match self.section {
            Section::Open => self.items(cx).len(),
            Section::Manage => self.manage_rows(cx).len(),
            Section::Secrets => 0,
        }
    }

    /// The rows of "Verwalten": connections without a tag, then one section per tag (see `tags::rows`).
    pub fn manage_rows(&self, cx: &ListCtx) -> Vec<MRow> {
        tags::rows(
            cx.manage,
            cx.visible,
            &self.folded_tags,
            &tangram_config::TagQuery::parse(&self.search),
            !self.search.trim().is_empty(),
        )
    }

    /// The name of the selected tag row of "Verwalten".
    pub fn selected_tag(&self, cx: &ListCtx) -> Option<String> {
        match self.manage_rows(cx).get(self.manage_sel)? {
            MRow::Tag { name, .. } => Some(name.clone()),
            MRow::Entry { .. } => None,
        }
    }

    /// Folds or unfolds the section of `tag`.
    pub fn toggle_tag(&mut self, tag: &str) {
        let key = fold_key(tag);
        if !self.folded_tags.remove(&key) {
            self.folded_tags.insert(key);
        }
    }

    pub fn selected(&self) -> usize {
        match self.section {
            Section::Open => self.open_sel,
            Section::Manage => self.manage_sel,
            Section::Secrets => 0,
        }
    }

    fn set_selected(&mut self, i: usize, cx: &ListCtx) {
        match self.section {
            Section::Open => self.select_open(i, cx),
            Section::Manage => self.manage_sel = i,
            Section::Secrets => {}
        }
    }

    /// Selects line `i` of "Offen" and remembers what it is.
    pub fn select_open(&mut self, i: usize, cx: &ListCtx) {
        self.open_sel = i;
        self.anchor = self.anchor_at(i, cx);
    }

    fn anchor_at(&self, i: usize, cx: &ListCtx) -> Option<Anchor> {
        Some(match *self.items(cx).get(i)? {
            OpenItem::Conn(c) => Anchor {
                target: cx.open.get(c)?.target.clone(),
                session: None,
            },
            OpenItem::Session(c, s) => {
                let row = cx.open.get(c)?;
                Anchor {
                    target: row.target.clone(),
                    session: Some(row.children.get(s)?.id.clone()),
                }
            }
        })
    }

    /// Keeps the selection inside the lists (they change under it). In "Offen" it stays on the same connection
    /// or session when sessions come and go; when that one is gone, on its connection, else at its place.
    pub fn clamp(&mut self, cx: &ListCtx) {
        let items = self.items(cx);
        if let Some(a) = &self.anchor {
            let found = items
                .iter()
                .position(|it| match *it {
                    OpenItem::Conn(c) => {
                        a.session.is_none() && cx.open.get(c).is_some_and(|r| r.target == a.target)
                    }
                    OpenItem::Session(c, s) => {
                        cx.open.get(c).is_some_and(|r| r.target == a.target)
                            && a.session.as_deref()
                                == cx.open.get(c).and_then(|r| r.children.get(s)).map(|x| x.id.as_str())
                    }
                })
                .or_else(|| {
                    items.iter().position(|it| {
                        matches!(*it, OpenItem::Conn(c) if cx.open.get(c).is_some_and(|r| r.target == a.target))
                    })
                });
            if let Some(i) = found {
                self.open_sel = i;
            }
        }
        self.open_sel = self.open_sel.min(items.len().saturating_sub(1));
        self.anchor = self.anchor_at(self.open_sel, cx);
        let rows = self.manage_rows(cx).len();
        self.manage_sel = self.manage_sel.min(rows.saturating_sub(1));
    }

    /// The connection of the selected line (of a session: the one it belongs to).
    pub fn selected_open<'a>(&self, cx: &ListCtx<'a>) -> Option<&'a OpenRow> {
        match *self.items(cx).get(self.open_sel)? {
            OpenItem::Conn(c) | OpenItem::Session(c, _) => cx.open.get(c),
        }
    }

    /// The selected session of "Offen" with its connection.
    pub fn selected_session<'a>(&self, cx: &ListCtx<'a>) -> Option<(&'a OpenRow, &'a SessionRow)> {
        match *self.items(cx).get(self.open_sel)? {
            OpenItem::Session(c, s) => {
                let row = cx.open.get(c)?;
                Some((row, row.children.get(s)?))
            }
            OpenItem::Conn(_) => None,
        }
    }

    /// Folds or unfolds the tree of the connection `key`.
    pub fn toggle_fold(&mut self, key: &ConnectionKey) {
        if !self.folded.remove(key) {
            self.folded.insert(key.clone());
        }
    }

    /// The command of a click on session `s` of connection `c`.
    pub fn session_cmd(row: &OpenRow, s: &SessionRow) -> Option<ConnCmd> {
        let Target::Ssh {
            name,
            key: Some(key),
        } = &row.target
        else {
            return None;
        };
        Some(ConnCmd::SessionOpen {
            name: name.clone(),
            key: key.clone(),
            id: s.id.clone(),
        })
    }

    pub fn selected_manage<'a>(&self, cx: &ListCtx<'a>) -> Option<&'a ManageItem> {
        match self.manage_rows(cx).get(self.manage_sel)? {
            MRow::Entry { idx, .. } => cx.manage.get(*idx),
            MRow::Tag { .. } => None,
        }
    }

    pub fn set_section(&mut self, section: Section) -> Option<ConnCmd> {
        if self.section == section {
            return None;
        }
        self.section = section;
        self.focus = Focus::List;
        self.info = None;
        (section == Section::Manage).then_some(ConnCmd::RefreshWsl)
    }

    /// The buttons below the list of the current section.
    pub fn buttons(&self, cx: &ListCtx) -> Vec<Btn> {
        let btn = |label: Text, act, enabled| Btn {
            label,
            act,
            enabled,
            danger: false,
        };
        match self.section {
            Section::Secrets => Vec::new(),
            Section::Open => {
                let row = self.selected_open(cx);
                let can_end =
                    |r: &OpenRow| r.live && matches!(r.target, Target::Ssh { .. } | Target::Rdp(_));
                let any_live_ssh = cx.open.iter().any(can_end);
                let disconnect = btn(
                    t::conn::btn_disconnect(),
                    BtnAct::Disconnect,
                    row.is_some_and(can_end),
                );
                let all = Btn {
                    danger: true,
                    ..btn(
                        t::conn::btn_disconnect_all(),
                        BtnAct::DisconnectAll,
                        any_live_ssh,
                    )
                };
                // Not about the selected row: all blocks of the window, one tab per connection.
                let spread = cx
                    .spread
                    .then(|| btn(t::conn::btn_spread(), BtnAct::Spread, true));
                if let Some((_, s)) = self.selected_session(cx) {
                    // A session of the tree: its own actions first, then those of its connection.
                    let mut v = vec![
                        btn(s.click_label(), BtnAct::SessionOpen, true),
                        Btn {
                            danger: true,
                            ..btn(t::conn::btn_end_session(), BtnAct::SessionEnd, true)
                        },
                        disconnect,
                        all,
                    ];
                    v.extend(spread);
                    return v;
                }
                let mut v = vec![
                    btn(t::conn::btn_open_block(), BtnAct::OpenBlock, row.is_some()),
                    btn(t::conn::btn_reconnect(), BtnAct::Reconnect, row.is_some()),
                ];
                // A connection that only stays for its transfers or the installation of its helper.
                if let Some(r) = row.filter(|r| r.in_background()) {
                    let (label, enabled) = if r.background.transfers > 0 {
                        (
                            t::conn::btn_cancel_transfers(r.background.transfers),
                            !r.background.cancelled,
                        )
                    } else {
                        (t::conn::btn_cancel_install(), true)
                    };
                    v.push(btn(label, BtnAct::CancelBackground, enabled));
                }
                v.push(disconnect);
                v.push(all);
                v.extend(spread);
                v
            }
            Section::Manage => {
                if let Some(MRow::Tag { folded, count, .. }) =
                    self.manage_rows(cx).get(self.manage_sel).cloned()
                {
                    return vec![
                        btn(t::conn::btn_new_ssh(), BtnAct::New, true),
                        btn(t::conn::btn_new_rdp(), BtnAct::NewRdp, true),
                        btn(t::conn::btn_open_all(), BtnAct::OpenAll, count > 0),
                        btn(
                            if folded {
                                t::conn::menu_unfold()
                            } else {
                                t::conn::menu_fold()
                            },
                            BtnAct::ToggleTag,
                            true,
                        ),
                    ];
                }
                let item = self.selected_manage(cx);
                let ssh = item.is_some_and(|i| i.entry.kind == ConnectionKind::Ssh);
                let rdp = item.is_some_and(|i| i.entry.kind == ConnectionKind::Rdp);
                let source = item.map(|i| i.entry.source);
                let mut delete = btn(
                    t::conn::btn_delete(),
                    BtnAct::Delete,
                    (ssh || rdp) && source == Some(ConnectionSource::Own),
                );
                delete.danger = true;
                if ssh && source == Some(ConnectionSource::SshConfigWithOverrides) {
                    delete = Btn {
                        label: t::conn::btn_remove_overrides(),
                        act: BtnAct::RemoveOverrides,
                        enabled: true,
                        danger: true,
                    };
                }
                let mut v = vec![
                    btn(t::conn::btn_new_ssh(), BtnAct::New, true),
                    btn(t::conn::btn_new_rdp(), BtnAct::NewRdp, true),
                    btn(
                        t::conn::btn_edit(),
                        BtnAct::Edit,
                        ssh || rdp || item.is_some_and(|i| i.entry.kind == ConnectionKind::Wsl),
                    ),
                    btn(
                        t::conn::btn_connect(),
                        BtnAct::Connect,
                        item.is_some_and(|i| i.target().is_some()),
                    ),
                    delete,
                ];
                if (ssh || rdp) && item.is_some_and(|i| i.remembered) {
                    v.push(btn(t::conn::btn_forget(), BtnAct::ForgetPassword, true));
                }
                v
            }
        }
    }

    /// Runs button `act` for the selected row.
    pub fn activate(&mut self, act: BtnAct, cx: &ListCtx) -> Option<ConnCmd> {
        self.info = None;
        match act {
            BtnAct::OpenBlock => self
                .selected_open(cx)
                .map(|r| ConnCmd::OpenBlock(r.target.clone())),
            BtnAct::Reconnect => self
                .selected_open(cx)
                .map(|r| ConnCmd::Reconnect(r.target.clone())),
            BtnAct::Disconnect => self
                .selected_open(cx)
                .map(|r| ConnCmd::Disconnect(r.target.clone())),
            BtnAct::DisconnectAll => Some(ConnCmd::DisconnectAll),
            BtnAct::Spread => Some(ConnCmd::Spread),
            BtnAct::CancelBackground => {
                let r = self.selected_open(cx).filter(|r| r.in_background())?;
                match &r.target {
                    Target::Ssh { key: Some(k), .. } => Some(ConnCmd::CancelBackground(k.clone())),
                    _ => None,
                }
            }
            BtnAct::SessionOpen => self
                .selected_session(cx)
                .and_then(|(r, s)| Self::session_cmd(r, s)),
            BtnAct::SessionEnd => {
                let (r, s) = self.selected_session(cx)?;
                if let Target::Ssh {
                    name,
                    key: Some(key),
                } = &r.target
                {
                    self.confirm = Some(Confirm::end_session(name, key, &s.id, s.text()));
                }
                None
            }
            BtnAct::New => {
                self.form = Some(
                    EditForm::new_entry()
                        .with_tags(cx.tags())
                        .with_secrets(cx.secret_names)
                        .with_themes(&cx.validate.themes),
                );
                None
            }
            BtnAct::NewRdp => {
                self.form = Some(
                    EditForm::new_rdp()
                        .with_tags(cx.tags())
                        .with_secrets(cx.secret_names),
                );
                None
            }
            BtnAct::Edit => {
                let item = self.selected_manage(cx)?;
                match item.entry.kind {
                    ConnectionKind::Ssh => {
                        self.form = Some(
                            EditForm::edit(&item.entry, cx.connections)
                                .with_tags(cx.tags())
                                .with_secrets(cx.secret_names)
                                .with_themes(&cx.validate.themes),
                        );
                    }
                    ConnectionKind::Rdp => {
                        // The pin file is read here, once, never per frame.
                        let pin = cx
                            .connections
                            .rdp()
                            .iter()
                            .find(|r| r.name.eq_ignore_ascii_case(&item.entry.id))
                            .and_then(|r| {
                                let (host, port) = (r.host.clone()?, r.port.unwrap_or(3389));
                                tangram_rdp::KnownHosts::new(cx.rdp_known_hosts)
                                    .get(&host, port)
                                    .ok()
                                    .flatten()
                                    .map(|_| (host, port))
                            });
                        let one_shot = cx
                            .rdp_one_shot_passwords
                            .iter()
                            .any(|n| n.eq_ignore_ascii_case(&item.entry.id));
                        self.form = Some(
                            EditForm::edit_rdp(&item.entry, cx.connections, item.remembered, pin)
                                .with_tags(cx.tags())
                                .with_one_shot_password(one_shot)
                                .with_secrets(cx.secret_names),
                        );
                    }
                    ConnectionKind::Wsl => {
                        let open_in_tab = cx.connections.wsl_open_in_tab(&item.entry.id);
                        self.form =
                            Some(EditForm::edit_wsl(&item.entry, open_in_tab).with_tags(cx.tags()));
                    }
                    ConnectionKind::Local => {}
                }
                None
            }
            BtnAct::OpenAll => {
                let tag = self.selected_tag(cx)?;
                let targets = tags::member_targets(cx.manage, &tag);
                if targets.is_empty() {
                    self.info = Some((t::conn::info_tag_empty(), true));
                    return None;
                }
                if targets.len() > OPEN_ALL_ASK_ABOVE {
                    self.confirm = Some(Confirm::open_tag(&tag, targets));
                    return None;
                }
                Some(ConnCmd::OpenAll { targets })
            }
            BtnAct::ToggleTag => {
                if let Some(g) = self.selected_tag(cx) {
                    self.toggle_tag(&g);
                }
                None
            }
            BtnAct::Connect => self
                .selected_manage(cx)
                .and_then(ManageItem::target)
                .map(ConnCmd::OpenBlock),
            BtnAct::Delete => {
                let item = self.selected_manage(cx)?;
                self.confirm = Some(if item.entry.kind == ConnectionKind::Rdp {
                    Confirm::delete_rdp(&item.entry.id, item.remembered)
                } else {
                    Confirm::delete(&item.entry.id)
                });
                None
            }
            BtnAct::RemoveOverrides => {
                let item = self.selected_manage(cx)?;
                self.confirm = Some(Confirm::remove_overrides(&item.entry.id));
                None
            }
            BtnAct::ForgetPassword => {
                self.selected_manage(cx)
                    .filter(|i| i.remembered)
                    .map(|i| match i.entry.kind {
                        ConnectionKind::Rdp => ConnCmd::ForgetRdpPassword(i.entry.id.clone()),
                        _ => ConnCmd::ForgetPassword(i.entry.id.clone()),
                    })
            }
        }
    }
}

impl ConnView {
    /// Typed or pasted text: into the form's field, or the search of "Verwalten".
    pub fn text(&mut self, text: &str) {
        if let Some(f) = &mut self.form {
            f.text(text);
        } else if !self.is_modal() && self.section == Section::Manage {
            self.search.extend(text.chars().filter(|c| !c.is_control()));
            self.manage_sel = 0;
            self.focus = Focus::List;
        }
    }

    /// Validates the form; the command that writes the entry if it is fine.
    pub fn save_form(&mut self, cx: &ListCtx) -> Option<ConnCmd> {
        let form = self.form.as_mut()?;
        if let Some(name) = form.wsl.clone() {
            let tags = tangram_config::normalize_tags(form.value(FieldId::Tags));
            let open_in_tab = open_in_tab_of(form.value(FieldId::OpenInTab));
            return Some(ConnCmd::SaveWsl {
                name,
                tags,
                open_in_tab,
            });
        }
        if form.rdp.is_some() {
            let save = form.validate_rdp(cx.validate)?;
            return Some(ConnCmd::SaveRdp {
                original: form.original.clone(),
                entry: Box::new(save.entry),
                password: save.password,
                one_shot: save.one_shot,
                forget_pin: save.forget_pin,
            });
        }
        let entry = form.validate(cx.validate)?;
        let from_config = matches!(
            form.source,
            Some(ConnectionSource::SshConfig | ConnectionSource::SshConfigWithOverrides)
        );
        let remove = from_config && is_empty_override(&entry);
        Some(ConnCmd::Save {
            original: form.original.clone(),
            entry: Box::new(entry),
            remove,
        })
    }

    /// Runs a button or key outcome of the form.
    pub fn form_outcome(&mut self, outcome: FormOutcome, cx: &ListCtx) -> Option<ConnCmd> {
        match outcome {
            FormOutcome::Cancel => {
                self.form = None;
                None
            }
            FormOutcome::Save => self.save_form(cx),
        }
    }

    /// Runs the answer of the confirmation.
    /// A question or the choice of a tab covers the lists (they take no input).
    pub fn is_modal(&self) -> bool {
        self.confirm.is_some() || self.tab_choice.is_some() || self.sessions.is_some()
    }

    /// A button or key of the list of sessions: the command to run, or a question.
    pub fn panel_act(&mut self, act: PanelAct) -> Option<ConnCmd> {
        let p = self.sessions.as_mut()?;
        if !p.enabled(act) {
            return None;
        }
        match act {
            PanelAct::Close => {
                self.sessions = None;
                None
            }
            PanelAct::Open => {
                let cmd = p.open_cmd();
                // The block comes forward (or opens) beside the list: the list is done.
                self.sessions = None;
                cmd
            }
            PanelAct::End => {
                let r = p.selected()?;
                self.confirm = Some(Confirm::end_session(
                    &p.name,
                    &p.key,
                    &r.row.id,
                    r.row.text(),
                ));
                None
            }
            PanelAct::EndAll => {
                self.confirm = Some(Confirm::end_all(&p.name, &p.key, p.rows.len()));
                None
            }
        }
    }

    /// Tab `dest` was chosen for what the open choice opens.
    pub fn tab_chosen(&mut self, dest: TabDest) -> Option<ConnCmd> {
        let c = self.tab_choice.take()?;
        Some(ConnCmd::OpenIn { what: c.what, dest })
    }

    pub fn confirm_answer(&mut self, yes: bool) -> Option<ConnCmd> {
        let c = self.confirm.take()?;
        if !yes {
            return None;
        }
        Some(match c.kind {
            ConfirmKind::Delete(n) => ConnCmd::Delete(n),
            ConfirmKind::RemoveOverrides(n) => ConnCmd::RemoveOverrides(n),
            ConfirmKind::DeleteRdp(n) => ConnCmd::DeleteRdp(n),
            ConfirmKind::EndSession { name, key, id } => ConnCmd::SessionEnd { name, key, id },
            ConfirmKind::RemoveHelper { name, key, mode } => {
                ConnCmd::RemoveHelperNow { name, key, mode }
            }
            ConfirmKind::EndAll { name, key } => ConnCmd::EndAllNow { name, key },
            ConfirmKind::UpdateHelper { name, key, purpose } => {
                ConnCmd::UpdateHelperNow { name, key, purpose }
            }
            ConfirmKind::OpenAll { targets } => ConnCmd::OpenAll { targets },
        })
    }

    /// Moves the keyboard to the next (previous) enabled button; after the last one back to
    /// the list.
    fn step_focus(&mut self, forward: bool, cx: &ListCtx) {
        let enabled: Vec<usize> = self
            .buttons(cx)
            .iter()
            .enumerate()
            .filter(|(_, b)| b.enabled)
            .map(|(i, _)| i)
            .collect();
        self.focus = match (self.focus, forward) {
            (Focus::List, true) => enabled.first().map_or(Focus::List, |&i| Focus::Buttons(i)),
            (Focus::List, false) => enabled.last().map_or(Focus::List, |&i| Focus::Buttons(i)),
            (Focus::Buttons(c), true) => enabled
                .iter()
                .find(|&&i| i > c)
                .map_or(Focus::List, |&i| Focus::Buttons(i)),
            (Focus::Buttons(c), false) => enabled
                .iter()
                .rev()
                .find(|&&i| i < c)
                .map_or(Focus::List, |&i| Focus::Buttons(i)),
        };
    }

    /// A key press in the block.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers, cx: &ListCtx) -> Option<ConnCmd> {
        if self.form.is_some() {
            let outcome = self.form.as_mut().and_then(|f| f.key(key, mods));
            return outcome.and_then(|o| self.form_outcome(o, cx));
        }
        if let Some(c) = &mut self.tab_choice {
            return match c.key(key, mods) {
                ChoiceKey::None => None,
                ChoiceKey::Cancel => {
                    self.tab_choice = None;
                    None
                }
                ChoiceKey::Chosen(dest) => self.tab_chosen(dest),
            };
        }
        if let Some(c) = &mut self.confirm {
            return match c.key(key) {
                Some(yes) => self.confirm_answer(yes),
                None => None,
            };
        }
        if let Some(p) = &mut self.sessions {
            return p.key(key).and_then(|a| self.panel_act(a));
        }
        if self.section == Section::Secrets {
            // The content belongs to egui's widgets; only the tab switch is ours.
            return match key {
                egui::Key::ArrowLeft => self.set_section(Section::Manage),
                _ => None,
            };
        }
        self.clamp(cx);
        self.reveal = true;
        let n = self.len(cx);
        let buttons = self.buttons(cx);
        match key {
            egui::Key::Tab => self.step_focus(!mods.shift, cx),
            egui::Key::ArrowLeft | egui::Key::ArrowRight => {
                let forward = key == egui::Key::ArrowRight;
                match self.focus {
                    Focus::Buttons(_) => self.step_focus(forward, cx),
                    Focus::List => {
                        let to = self.section.neighbour(forward, !self.no_secrets_tab);
                        return self.set_section(to);
                    }
                }
            }
            egui::Key::ArrowUp
            | egui::Key::ArrowDown
            | egui::Key::Home
            | egui::Key::End
            | egui::Key::PageUp
            | egui::Key::PageDown => {
                self.focus = Focus::List;
                let cur = self.selected();
                let next = match key {
                    egui::Key::ArrowUp => cur.saturating_sub(1),
                    egui::Key::ArrowDown => cur + 1,
                    egui::Key::Home => 0,
                    egui::Key::End => n.saturating_sub(1),
                    egui::Key::PageUp => cur.saturating_sub(10),
                    _ => cur + 10,
                };
                self.set_selected(next.min(n.saturating_sub(1)), cx);
                self.info = None;
            }
            egui::Key::Enter => {
                let act = match self.focus {
                    Focus::Buttons(i) => buttons.get(i).filter(|b| b.enabled).map(|b| b.act),
                    Focus::List => match self.section {
                        Section::Open if self.selected_session(cx).is_some() => {
                            Some(BtnAct::SessionOpen)
                        }
                        Section::Open => Some(BtnAct::OpenBlock),
                        Section::Manage if self.selected_tag(cx).is_some() => {
                            Some(BtnAct::ToggleTag)
                        }
                        Section::Manage => Some(BtnAct::Connect),
                        Section::Secrets => None,
                    },
                };
                return act.and_then(|a| self.activate(a, cx));
            }
            egui::Key::Delete => {
                let act = buttons
                    .iter()
                    .find(|b| {
                        matches!(
                            b.act,
                            BtnAct::Delete
                                | BtnAct::RemoveOverrides
                                | BtnAct::Disconnect
                                | BtnAct::SessionEnd
                        )
                    })
                    .filter(|b| b.enabled)
                    .map(|b| b.act);
                return act.and_then(|a| self.activate(a, cx));
            }
            egui::Key::Backspace if self.section == Section::Manage => {
                if mods.ctrl {
                    self.search.clear();
                } else {
                    self.search.pop();
                }
                self.manage_sel = 0;
            }
            egui::Key::Escape => {
                if self.focus != Focus::List {
                    self.focus = Focus::List;
                } else if !self.search.is_empty() {
                    self.search.clear();
                    self.manage_sel = 0;
                } else {
                    self.info = None;
                }
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_config::{OwnConnections, SshConfig};
    use tangram_i18n::Lang;
    use tangram_ssh::DisconnectReason;

    /// A text in German (the language of the assertions).
    trait De {
        fn de(&self) -> String;
        fn en(&self) -> String;
    }

    impl De for Text {
        fn de(&self) -> String {
            self.resolve_in(Lang::De)
        }
        fn en(&self) -> String {
            self.resolve_in(Lang::En)
        }
    }

    fn key(name: &str, port: u16) -> ConnectionKey {
        ConnectionKey::new(name, "alice", "10.0.0.5", port)
    }

    fn connections() -> Connections {
        let ssh = SshConfig::parse_str(
            "Host web\n HostName web.example.org\n User bob\n Port 2200\n ProxyJump jump\nHost db\n HostName db.example.org\n",
            std::path::Path::new("."),
            std::path::Path::new("."),
        );
        let own = OwnConnections {
            ssh: vec![
                OwnSsh {
                    name: "build".into(),
                    host: Some("build.example.org".into()),
                    font_size: Some(14.0),
                    ..OwnSsh::default()
                },
                OwnSsh {
                    name: "db".into(),
                    user: Some("root".into()),
                    ..OwnSsh::default()
                },
            ],
            rdp: vec![tangram_config::OwnRdp {
                name: "pc01".into(),
                host: Some("pc01.example.org".into()),
                user: Some("ich".into()),
                domain: Some("FIRMA".into()),
                ..Default::default()
            }],
            ..OwnConnections::default()
        };
        Connections {
            ssh_config: ssh,
            own,
            ..Connections::default()
        }
    }

    fn items(c: &Connections) -> Vec<ManageItem> {
        manage_items(&[], &[WslDistribution::new("Ubuntu", true)], c)
    }

    fn vctx() -> ValidateCtx {
        ValidateCtx {
            own_names: vec!["build".into(), "db".into()],
            themes: vec!["One Half Dark".into()],
            rdp_names: vec!["pc01".into()],
        }
    }

    /// An open form holds keys and lazy texts, so a language switch changes what it shows without
    /// touching what it saves.
    #[test]
    fn an_open_form_follows_the_language() {
        let mut f = EditForm::new_entry();
        assert_eq!(f.title.de(), "Neue SSH-Verbindung");
        assert_eq!(f.title.en(), "New SSH connection");
        let i = f
            .fields
            .iter()
            .position(|x| x.id == FieldId::Durable)
            .unwrap();
        f.cycle(i, true);
        let field = &f.fields[i];
        // The value is a key, not the shown text.
        assert_eq!(field.value, DURABLE_ALWAYS);
        let choice = field
            .choices
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.value == field.value)
            .unwrap();
        assert_eq!(field.choice_text(choice).de(), "Immer dauerhaft");
        assert_eq!(field.choice_text(choice).en(), "Always durable");
        // The empty choice shows the placeholder, also in the language of the moment.
        let none = &field.choices.as_ref().unwrap()[0];
        assert_eq!(field.choice_text(none).en(), "Ask for every new shell");
        f.fields[0].value = "web".into();
        let saved = f.validate(&vctx()).unwrap();
        assert_eq!(saved.durable, Some(true));
        // An error shown before the switch is the same text in the other language afterwards.
        f.fields[0].value = "a b".into();
        assert!(f.validate(&vctx()).is_none());
        let e = f.fields[0].error.clone().unwrap();
        assert!(e.de().starts_with("Der Name darf keine Leerzeichen"));
        assert!(e.en().starts_with("The name must not contain spaces"));
    }

    #[test]
    fn confirmations_and_status_follow_the_language() {
        let c = Confirm::delete("web");
        assert!(c.text.de().contains("„web“") && c.text.de().contains("„Abbrechen“"));
        assert!(c.text.en().contains("“web”") && c.text.en().contains("“Cancel”"));
        assert_eq!(
            (c.ok_label.de(), c.ok_label.en()),
            ("Löschen".into(), "Delete".into())
        );
        let k = key("web", 22);
        let many = Confirm::remove_helper("web", &k, "~/.tangram", Some(&["a".into(), "b".into()]));
        assert!(
            many.text
                .de()
                .contains("laufen noch 2 dauerhafte Sitzungen (a, b)")
        );
        assert!(
            many.text
                .en()
                .contains("2 durable sessions are still running on web (a, b)")
        );
        let one = Confirm::remove_helper("web", &k, "~/.tangram", Some(&["a".into()]));
        assert!(
            one.text
                .en()
                .contains("A durable session is still running on web (a)")
        );
        assert_eq!(since_text(1).en(), "for 1 s");
        assert_eq!(since_text(90_000).en(), "for 1 day");
        assert_eq!(since_text(400_000).en(), "for 4 days");
    }

    #[test]
    fn chips_name_the_source() {
        assert_eq!(chip_text(ConnectionSource::SshConfig).de(), "ssh/config");
        assert_eq!(chip_text(ConnectionSource::Own).de(), "eigen");
        assert_eq!(
            chip_text(ConnectionSource::SshConfigWithOverrides).de(),
            "ssh/config + eigen"
        );
        assert_eq!(chip_text(ConnectionSource::Wsl).de(), "WSL");
        assert_eq!(chip_text(ConnectionSource::Local).de(), "lokal");
        // The list takes the source from the connections: web only in ssh_config, db in both,
        // build only own.
        let c = connections();
        let it = items(&c);
        let chip = |n: &str| {
            chip_text(
                it.iter()
                    .find(|i| i.entry.name == n)
                    .map(|i| i.entry.source)
                    .unwrap(),
            )
        };
        assert_eq!(chip("web").de(), "ssh/config");
        assert_eq!(chip("db").de(), "ssh/config + eigen");
        assert_eq!(chip("build").de(), "eigen");
        assert_eq!(chip("Ubuntu").de(), "WSL");
    }

    #[test]
    fn details_and_filter() {
        let c = connections();
        let it = items(&c);
        let detail = |n: &str| {
            it.iter()
                .find(|i| i.entry.name == n)
                .unwrap()
                .detail
                .clone()
        };
        assert_eq!(detail("web").de(), "bob@web.example.org:2200");
        assert_eq!(detail("pc01").de(), "RDP · FIRMA\\ich@pc01.example.org");
        let names = |f: &str| -> Vec<String> {
            filter_manage(&it, f)
                .into_iter()
                .map(|i| it[i].entry.name.clone())
                .collect()
        };
        assert_eq!(names("").len(), it.len());
        // The filter matches the texts as shown: the search follows the language.
        tangram_i18n::with_language(Lang::De, || {
            assert_eq!(names("ssh/config + eigen"), ["db"]);
            assert_eq!(names("ssh/config web"), ["web"]);
            assert_eq!(names("WSL"), ["Ubuntu"]);
            assert!(names("gibtesnicht").is_empty());
        });
        tangram_i18n::with_language(Lang::En, || {
            assert_eq!(names("ssh/config + own"), ["db"]);
            assert!(names("eigen").is_empty());
        });
    }

    fn set(f: &mut EditForm, id: FieldId, v: &str) {
        f.fields.iter_mut().find(|x| x.id == id).unwrap().value = v.to_owned();
    }

    #[test]
    fn form_validation() {
        let cx = vctx();
        let mut f = EditForm::new_entry();
        // Nothing typed: the name is missing.
        assert!(f.validate(&cx).is_none());
        assert!(f.fields[0].error.is_some());
        assert_eq!(f.cursor, 0);

        set(&mut f, FieldId::Name, "my host");
        assert!(f.validate(&cx).is_none(), "spaces in the name");
        set(&mut f, FieldId::Name, "BUILD");
        assert!(f.validate(&cx).is_none(), "name taken (ignoring case)");
        set(&mut f, FieldId::Name, "new");
        set(&mut f, FieldId::Port, "0");
        assert!(f.validate(&cx).is_none());
        // The port is the fifth field (name, tags, host, user, port).
        assert!(f.fields[4].error.is_some());
        assert_eq!(f.cursor, 4);
        set(&mut f, FieldId::Port, "70000");
        assert!(f.validate(&cx).is_none());
        set(&mut f, FieldId::Port, "2222");
        set(&mut f, FieldId::Theme, "Unbekannt");
        assert!(f.validate(&cx).is_none());
        assert!(f.fields[10].error.is_some());
        set(&mut f, FieldId::Theme, "one half dark");
        set(&mut f, FieldId::User, "a@b");
        assert!(f.validate(&cx).is_none());
        set(&mut f, FieldId::User, " alice ");
        set(&mut f, FieldId::Host, " ");
        let e = f.validate(&cx).expect("valid");
        assert_eq!(e.name, "new");
        assert_eq!(e.port, Some(2222));
        assert_eq!(e.user.as_deref(), Some("alice"));
        assert_eq!(e.host, None, "an empty field is not stored");
        assert_eq!(e.theme.as_deref(), Some("one half dark"));
        assert!(f.fields.iter().all(|x| x.error.is_none()));
    }

    #[test]
    fn font_size_is_checked() {
        let cx = vctx();
        let mut f = EditForm::new_entry();
        set(&mut f, FieldId::Name, "x");
        set(&mut f, FieldId::FontSize, "2");
        assert!(f.validate(&cx).is_none());
        set(&mut f, FieldId::FontSize, "abc");
        assert!(f.validate(&cx).is_none());
        set(&mut f, FieldId::FontSize, "13,5");
        assert_eq!(f.validate(&cx).unwrap().font_size, Some(13.5));
    }

    #[test]
    fn port_field_takes_digits_only() {
        let mut f = EditForm::new_entry();
        f.cursor = 4;
        f.text("22a2 ");
        assert_eq!(f.fields[4].value, "222");
    }

    #[test]
    fn editing_keeps_what_the_form_does_not_show() {
        let c = connections();
        let it = items(&c);
        let build = &it.iter().find(|i| i.entry.name == "build").unwrap().entry;
        let mut f = EditForm::edit(build, &c);
        assert_eq!(f.value(FieldId::Host), "build.example.org");
        assert!(!f.name_locked());
        set(&mut f, FieldId::User, "carol");
        let e = f.validate(&vctx()).unwrap();
        assert_eq!(e.font_size, Some(14.0), "kept");
        assert_eq!(e.user.as_deref(), Some("carol"));
        // Renaming to the own name of the entry itself is fine, to another one is not.
        set(&mut f, FieldId::Name, "BUILD");
        assert!(f.validate(&vctx()).is_some());
        set(&mut f, FieldId::Name, "db");
        assert!(f.validate(&vctx()).is_none());
    }

    #[test]
    fn ssh_config_host_shows_its_values_as_placeholders() {
        let c = connections();
        let it = items(&c);
        let web = &it.iter().find(|i| i.entry.name == "web").unwrap().entry;
        let mut f = EditForm::edit(web, &c);
        assert!(f.name_locked());
        assert_eq!(f.cursor, 1, "the name cannot be edited");
        let ph = |f: &EditForm, id| {
            f.fields
                .iter()
                .find(|x| x.id == id)
                .unwrap()
                .placeholder
                .de()
        };
        assert_eq!(ph(&f, FieldId::Host), "web.example.org");
        assert_eq!(ph(&f, FieldId::User), "bob");
        assert_eq!(ph(&f, FieldId::Port), "2200");
        assert_eq!(ph(&f, FieldId::ProxyJump), "jump");
        // Nothing filled in: no deviation, the entry is removed rather than written.
        let e = f.validate(&vctx()).unwrap();
        assert!(is_empty_override(&e));
        // A filled field is a deviation.
        set(&mut f, FieldId::User, "root");
        let e = f.validate(&vctx()).unwrap();
        assert!(!is_empty_override(&e));
        assert_eq!(e.name, "web");
        // Text never goes into the locked name field.
        f.cursor = 0;
        f.text("x");
        assert_eq!(f.fields[0].value, "web");

        // db: deviation already stored, shown in the field.
        let db = &it.iter().find(|i| i.entry.name == "db").unwrap().entry;
        let f = EditForm::edit(db, &c);
        assert_eq!(f.value(FieldId::User), "root");
        assert_eq!(ph(&f, FieldId::Host), "db.example.org");
    }

    #[test]
    fn theme_selection_defaults_to_standard_and_survives_a_missing_scheme() {
        let c = connections();
        let it = items(&c);
        let names = vec!["Campbell".to_owned(), "Nord".to_owned()];
        let none = egui::Modifiers::NONE;
        let vc = ValidateCtx {
            themes: names.clone(),
            ..vctx()
        };
        let theme = |f: &EditForm| {
            f.fields
                .iter()
                .position(|x| x.id == FieldId::Theme)
                .unwrap()
        };
        // New entry: "Standard" (empty), the list goes through the schemes; no free text.
        let mut f = EditForm::new_entry().with_themes(&names);
        let t = theme(&f);
        assert_eq!(f.value(FieldId::Theme), "");
        f.cursor = t;
        f.text("typed");
        assert_eq!(f.value(FieldId::Theme), "");
        f.key(egui::Key::Space, none);
        assert_eq!(f.value(FieldId::Theme), "Campbell");
        f.key(egui::Key::ArrowRight, none);
        assert_eq!(f.value(FieldId::Theme), "Nord");
        f.key(egui::Key::ArrowRight, none);
        assert_eq!(f.value(FieldId::Theme), "", "wraps to Standard");
        f.key(egui::Key::ArrowLeft, none);
        set(&mut f, FieldId::Name, "neu");
        let e = f.validate(&vc).unwrap();
        assert_eq!(e.theme.as_deref(), Some("Nord"));

        // An entry whose scheme is gone shows "Standard" without an error; saving drops it.
        let mut c2 = c.clone();
        c2.own.ssh[0].theme = Some("Gone".into());
        let name = c2.own.ssh[0].name.clone();
        let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
        let mut f = EditForm::edit(entry, &c2).with_themes(&names);
        let field = &f.fields[theme(&f)];
        assert_eq!(field.value, "");
        assert!(field.error.is_none());
        assert_eq!(f.validate(&vc).unwrap().theme, None);

        // A scheme that exists is kept (spelling of the file).
        c2.own.ssh[0].theme = Some("nord".into());
        let f = EditForm::edit(entry, &c2).with_themes(&names);
        assert_eq!(f.value(FieldId::Theme), "Nord");
    }

    #[test]
    fn secret_selections() {
        let c = connections();
        let it = items(&c);
        let names = vec!["a".to_owned(), "b".to_owned()];
        let mut f = EditForm::new_entry().with_secrets(&names);
        let pw = f
            .fields
            .iter()
            .position(|x| x.id == FieldId::PasswordSecret)
            .unwrap();
        f.cursor = pw;
        let none = egui::Modifiers::NONE;
        f.text("typed");
        assert_eq!(f.value(FieldId::PasswordSecret), "", "no free text");
        f.key(egui::Key::Space, none);
        assert_eq!(f.value(FieldId::PasswordSecret), "a");
        f.key(egui::Key::ArrowRight, none);
        assert_eq!(f.value(FieldId::PasswordSecret), "b");
        f.key(egui::Key::ArrowRight, none);
        assert_eq!(f.value(FieldId::PasswordSecret), "", "wraps to none");
        f.key(egui::Key::ArrowLeft, none);
        assert_eq!(f.value(FieldId::PasswordSecret), "b");
        set(&mut f, FieldId::Name, "neu");
        let e = f.validate(&vctx()).unwrap();
        assert_eq!(e.password_secret.as_deref(), Some("b"));
        assert_eq!(e.passphrase_secret, None);
        f.cursor = pw;
        f.key(egui::Key::Backspace, none);
        assert_eq!(f.validate(&vctx()).unwrap().password_secret, None);

        // An entry referring to a secret that is gone keeps it, marked.
        let mut c2 = c.clone();
        c2.own.ssh[0].password_secret = Some("gone".into());
        let name = c2.own.ssh[0].name.clone();
        let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
        let f = EditForm::edit(entry, &c2).with_secrets(&names);
        let field = f
            .fields
            .iter()
            .find(|x| x.id == FieldId::PasswordSecret)
            .unwrap();
        assert_eq!(field.value, "gone");
        assert!(field.error.as_ref().unwrap().de().contains("gone"));
        assert!(
            field
                .choices
                .as_ref()
                .unwrap()
                .iter()
                .any(|c| c.value == "gone")
        );
        // No secrets at all: the placeholder says so.
        let f = EditForm::new_entry().with_secrets(&[]);
        let field = f
            .fields
            .iter()
            .find(|x| x.id == FieldId::PasswordSecret)
            .unwrap();
        assert_eq!(
            field.placeholder.de(),
            "keins (noch keine benannten Geheimnisse angelegt)"
        );
        assert_eq!(
            field.placeholder.en(),
            "none (no named secrets created yet)"
        );
    }

    #[test]
    fn durable_setting_has_three_choices() {
        // Ask (default, empty) / always durable / always normal; each shows and saves as itself.
        for (v, text) in [
            (None, ""),
            (Some(true), DURABLE_ALWAYS),
            (Some(false), DURABLE_NEVER),
        ] {
            // The field holds a language-neutral key, never the shown text.
            let mut c = connections();
            c.own.ssh[0].durable = v;
            let name = c.own.ssh[0].name.clone();
            let it = items(&c);
            let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
            let mut f = EditForm::edit(entry, &c);
            assert_eq!(f.value(FieldId::Durable), text);
            assert_eq!(f.validate(&vctx()).unwrap().durable, v);
            let field = f.fields.iter().find(|x| x.id == FieldId::Durable).unwrap();
            assert_eq!(field.placeholder.de(), "Bei jeder neuen Shell fragen");
            assert_eq!(field.placeholder.en(), "Ask for every new shell");
            assert_eq!(field.choices.as_ref().map(Vec::len), Some(3));
        }
    }

    #[test]
    fn helper_update_switch_keeps_empty_empty() {
        // Untouched stays as in the file (empty, auto, ask); a click writes.
        for v in [
            None,
            Some(tangram_config::HelperUpdate::Auto),
            Some(tangram_config::HelperUpdate::Ask),
        ] {
            let mut c = connections();
            c.own.ssh[0].helper_update = v;
            let name = c.own.ssh[0].name.clone();
            let it = items(&c);
            let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
            let mut f = EditForm::edit(entry, &c);
            assert_eq!(f.validate(&vctx()).unwrap().helper_update, v);
        }
        let mut f = EditForm::new_entry();
        let at = f
            .fields
            .iter()
            .position(|x| x.id == FieldId::HelperUpdate)
            .unwrap();
        assert!(!f.fields[at].switch_on(), "default: automatic");
        f.fields[at].set_switch(true);
        set(&mut f, FieldId::Name, "neu");
        set(&mut f, FieldId::Host, "h");
        assert_eq!(
            f.validate(&vctx()).unwrap().helper_update,
            Some(tangram_config::HelperUpdate::Ask)
        );
    }

    #[test]
    fn where_new_blocks_open_is_a_three_way_choice_in_every_form() {
        use tangram_config::OpenInTab;
        // SSH: an untouched field stays as in the file, a choice writes (and "as in the settings" removes).
        for v in [None, Some(OpenInTab::Tab), Some(OpenInTab::Beside)] {
            let mut c = connections();
            c.own.ssh[0].open_in_tab = v;
            let name = c.own.ssh[0].name.clone();
            let it = items(&c);
            let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
            let mut f = EditForm::edit(entry, &c);
            assert_eq!(f.value(FieldId::OpenInTab), open_in_tab_text(v));
            assert_eq!(f.validate(&vctx()).unwrap().open_in_tab, v);
        }
        let mut f = EditForm::new_entry();
        set(&mut f, FieldId::Name, "neu");
        set(&mut f, FieldId::Host, "h");
        assert_eq!(f.validate(&vctx()).unwrap().open_in_tab, None);
        set(&mut f, FieldId::OpenInTab, "tab");
        assert_eq!(
            f.validate(&vctx()).unwrap().open_in_tab,
            Some(OpenInTab::Tab)
        );
        set(&mut f, FieldId::OpenInTab, "beside");
        assert_eq!(
            f.validate(&vctx()).unwrap().open_in_tab,
            Some(OpenInTab::Beside)
        );
        // The choices: as in the settings (empty), in a new tab, beside the active block.
        let choices = f
            .fields
            .iter()
            .find(|x| x.id == FieldId::OpenInTab)
            .and_then(|x| x.choices.clone())
            .unwrap();
        let values: Vec<&str> = choices.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(values, ["", "tab", "beside"]);
        // An entry that only has this option is more than a copy of ~/.ssh/config.
        let mut e = OwnSsh {
            name: "x".into(),
            ..OwnSsh::default()
        };
        assert!(is_empty_override(&e));
        e.open_in_tab = Some(OpenInTab::Tab);
        assert!(!is_empty_override(&e));
        // WSL: the form shows the stored value and saves it with the tags.
        let fx = Fx::new("");
        let cx = fx.cx();
        let wsl = fx.it.iter().find(|i| i.entry.name == "Ubuntu").unwrap();
        let mut form = EditForm::edit_wsl(&wsl.entry, Some(OpenInTab::Beside));
        assert_eq!(form.value(FieldId::OpenInTab), "beside");
        set(&mut form, FieldId::OpenInTab, "tab");
        let mut v = ConnView {
            form: Some(form),
            ..ConnView::default()
        };
        assert!(matches!(
            v.save_form(&cx),
            Some(ConnCmd::SaveWsl {
                open_in_tab: Some(OpenInTab::Tab),
                ..
            })
        ));
    }

    #[test]
    fn helper_settings_can_be_switched_back() {
        // "Nie für diesen Rechner" shows in the form and can be undone there.
        let mut c = connections();
        c.own.ssh[0].helper = Some(false);
        let name = c.own.ssh[0].name.clone();
        let it = items(&c);
        let entry = &it.iter().find(|i| i.entry.id == name).unwrap().entry;
        let mut f = EditForm::edit(entry, &c);
        assert_eq!(f.value(FieldId::Helper), HELPER_NEVER);
        assert_eq!(f.value(FieldId::HelperUpdate), "");
        let none = egui::Modifiers::NONE;
        f.cursor = f
            .fields
            .iter()
            .position(|x| x.id == FieldId::Helper)
            .unwrap();
        f.key(egui::Key::ArrowRight, none);
        assert_eq!(f.value(FieldId::Helper), "", "back to: ask when connecting");
        let e = f.validate(&vctx()).unwrap();
        assert_eq!(e.helper, None);
        f.key(egui::Key::ArrowLeft, none);
        f.key(egui::Key::ArrowLeft, none);
        f.cursor = f
            .fields
            .iter()
            .position(|x| x.id == FieldId::HelperUpdate)
            .unwrap();
        f.key(egui::Key::Space, none);
        let e = f.validate(&vctx()).unwrap();
        assert_eq!(e.helper, Some(true));
        assert_eq!(e.helper_update, Some(tangram_config::HelperUpdate::Ask));
        // Other fields stay as they were.
        assert_eq!(e.host, c.own.ssh[0].host);
    }

    #[test]
    fn remembered_password_shows_and_can_be_forgotten() {
        let mut fx = Fx::new("");
        mark_remembered(&mut fx.it, &fx.c, |_, host, port| {
            host == "build.example.org" && port == 22
        });
        let i = fx.it.iter().position(|i| i.entry.name == "build").unwrap();
        assert!(fx.it[i].remembered);
        assert!(fx.it[i].detail.de().ends_with("Passwort gemerkt"));
        assert!(fx.it[i].detail.en().ends_with("password remembered"));
        assert_eq!(fx.it.iter().filter(|i| i.remembered).count(), 1);
        let cx = fx.cx();
        let mut v = ConnView {
            section: Section::Manage,
            ..ConnView::default()
        };
        v.manage_sel = fx.vis.iter().position(|&k| k == i).unwrap();
        let b = v.buttons(&cx);
        assert_eq!(b.last().map(|b| b.act), Some(BtnAct::ForgetPassword));
        assert_eq!(
            v.activate(BtnAct::ForgetPassword, &cx),
            Some(ConnCmd::ForgetPassword("build".into()))
        );
        // Others have no such button.
        v.manage_sel = fx.vis.iter().position(|&k| k != i).unwrap();
        assert!(
            !v.buttons(&cx)
                .iter()
                .any(|b| b.act == BtnAct::ForgetPassword)
        );
        assert_eq!(v.activate(BtnAct::ForgetPassword, &cx), None);
    }

    #[test]
    fn form_keyboard() {
        let mut f = EditForm::new_entry();
        let none = egui::Modifiers::NONE;
        f.text("abc");
        // Editing keys of a text field are egui's: the form leaves them alone.
        assert_eq!(f.key(egui::Key::Backspace, none), None);
        assert_eq!(f.fields[0].value, "abc");
        assert_eq!(f.key(egui::Key::Enter, none), None, "Enter: next field");
        assert_eq!(f.cursor, 1);
        assert_eq!(f.key(egui::Key::Tab, egui::Modifiers::SHIFT), None);
        assert_eq!(f.cursor, 0);
        // Shift+Tab from the first field wraps to the last button.
        f.key(egui::Key::Tab, egui::Modifiers::SHIFT);
        assert_eq!(f.cursor, f.save_position() + 1);
        assert_eq!(f.key(egui::Key::Enter, none), Some(FormOutcome::Cancel));
        f.key(egui::Key::ArrowLeft, none);
        assert_eq!(f.key(egui::Key::Enter, none), Some(FormOutcome::Save));
        assert_eq!(f.key(egui::Key::Escape, none), Some(FormOutcome::Cancel));
        // Enter in the last field saves.
        f.cursor = f.fields.len() - 1;
        assert_eq!(f.key(egui::Key::Enter, none), Some(FormOutcome::Save));
    }

    fn open_row(live: bool, ssh: bool) -> OpenRow {
        OpenRow {
            target: if ssh {
                Target::Ssh {
                    name: if live { "web" } else { "db" }.into(),
                    key: Some(key(if live { "web" } else { "db" }, 22)),
                }
            } else {
                Target::Wsl("Ubuntu".into())
            },
            title: "web".into(),
            detail: String::new(),
            status: t::conn::row_connected(),
            link: if live { Link::Up } else { Link::Down },
            live,
            blocks: 1,
            ended: 0,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Background::default(),
        }
    }

    #[test]
    fn open_rows_show_state_and_blocks() {
        let mut states = BTreeMap::new();
        states.insert(key("a", 22), ConnState::Connected);
        states.insert(key("b", 22), ConnState::Connecting);
        states.insert(
            key("c", 22),
            ConnState::Disconnected(DisconnectReason::ByUser),
        );
        states.insert(
            key("d", 22),
            ConnState::Disconnected(DisconnectReason::ByUser),
        );
        let info = |n: &str, blocks| SshInfo {
            name: n.into(),
            blocks,
            ended: 0,
        };
        let mut blocks = BTreeMap::new();
        blocks.insert(key("a", 22), info("a", 2));
        // c ended but still has a block; d ended without blocks (not shown).
        blocks.insert(key("c", 22), info("c", 1));
        // e: a block that never got a state.
        blocks.insert(key("e", 22), info("e", 1));
        let mut since = BTreeMap::new();
        let t = Instant::now();
        since.insert(key("a", 22), t);
        since.insert(key("c", 22), t);
        let mut wsl = BTreeMap::new();
        wsl.insert("Ubuntu".to_owned(), (2, 1));
        wsl.insert("Old".to_owned(), (1, 0));
        wsl.insert("None".to_owned(), (0, 0));
        let rows = open_rows(&states, &since, &blocks, &wsl);
        let by = |n: &str| rows.iter().find(|r| r.title == n).unwrap();
        assert_eq!(rows.len(), 6, "{rows:?}");
        assert_eq!(by("a").link, Link::Up);
        assert_eq!(by("a").blocks, 2);
        assert_eq!(by("a").since, Some(t));
        assert!(by("a").live);
        assert_eq!(by("a").status.de(), "Verbunden");
        // b is only known to the manager: its name comes from the key.
        assert_eq!(by("b").link, Link::Busy);
        assert_eq!(by("b").blocks, 0);
        assert_eq!(by("c").link, Link::Down);
        // The block of the ended connection is not counted as open.
        assert_eq!((by("c").blocks, by("c").ended), (0, 1));
        assert!(!by("c").live);
        assert_eq!(by("c").since, None, "no duration for an ended connection");
        assert!(by("c").status.de().starts_with("Getrennt"));
        assert_eq!(by("e").status.de(), "Noch nicht verbunden");
        assert!(rows.iter().all(|r| r.title != "d" && r.title != "None"));
        assert!(by("Ubuntu").live);
        assert!(!by("Old").live);
        assert_eq!(by("Old").status.de(), "Beendet");
    }

    #[test]
    fn target_names_and_durations() {
        assert_eq!(ssh_target_name(&key("web", 22)), "web");
        let typed = ConnectionKey::new("10.0.0.5", "alice", "10.0.0.5", 2222);
        assert_eq!(ssh_target_name(&typed), "alice@10.0.0.5:2222");
        let v6 = ConnectionKey::new("::1", "alice", "::1", 22);
        assert_eq!(ssh_target_name(&v6), "alice@[::1]");
        assert_eq!(format_duration(Duration::from_secs(5)), "5 s");
        assert_eq!(format_duration(Duration::from_secs(200)), "3 min 20 s");
        assert_eq!(format_duration(Duration::from_secs(7500)), "2 h 05 min");
        assert_eq!(
            Target::Wsl("U".into()).choice(),
            Some(Choice::Wsl("U".into()))
        );
        // RDP is no choice of the picker; its block spec names the connection.
        let rdp = Target::Rdp("pc".into());
        assert_eq!(rdp.choice(), None);
        assert_eq!(
            rdp.spec(),
            tangram_layout::BlockSpec::Rdp {
                connection: "pc".into()
            }
        );
    }

    #[test]
    fn rdp_rows_count_blocks_and_show_the_state() {
        let mut m = BTreeMap::new();
        let info = |up, busy, blocks| crate::rdp::RdpInfo {
            detail: "pc:3389".into(),
            blocks,
            up,
            busy,
        };
        m.insert("a".to_owned(), info(1, 0, 2));
        m.insert("b".to_owned(), info(0, 1, 1));
        m.insert("c".to_owned(), info(0, 0, 1));
        m.insert("d".to_owned(), info(0, 0, 0));
        let rows = rdp_rows(&m);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].target, Target::Rdp("a".into()));
        assert_eq!(rows[0].detail, "RDP · pc:3389");
        assert_eq!((rows[0].link, rows[0].live), (Link::Up, true));
        assert_eq!((rows[0].blocks, rows[0].ended), (1, 1));
        assert_eq!(
            (rows[1].link, rows[1].status.de().as_str()),
            (Link::Busy, "Verbindet …")
        );
        assert_eq!((rows[2].link, rows[2].live), (Link::Down, false));
        assert_eq!((rows[2].blocks, rows[2].ended), (0, 1));
    }

    struct Fx {
        c: Connections,
        it: Vec<ManageItem>,
        vis: Vec<usize>,
        open: Vec<OpenRow>,
        v: ValidateCtx,
        secrets: Vec<String>,
    }

    impl Fx {
        fn new(search: &str) -> Self {
            let c = connections();
            let it = items(&c);
            let vis = filter_manage(&it, search);
            Self {
                c,
                it,
                vis,
                open: vec![open_row(true, true), open_row(false, true)],
                v: vctx(),
                secrets: vec!["db-pw".into(), "key".into()],
            }
        }

        fn cx(&self) -> ListCtx<'_> {
            ListCtx {
                open: &self.open,
                manage: &self.it,
                visible: &self.vis,
                validate: &self.v,
                connections: &self.c,
                secret_names: &self.secrets,
                rdp_known_hosts: std::path::Path::new("nonexistent-rdp-known-hosts.toml"),
                rdp_one_shot_passwords: &[],
                spread: false,
            }
        }
    }

    const NONE: egui::Modifiers = egui::Modifiers::NONE;

    fn session(id: &str, title: &str, open: bool) -> SessionRow {
        SessionRow {
            id: id.into(),
            title: title.into(),
            since: since_text(3 * 3600),
            open,
            ended: false,
            run_as: None,
        }
    }

    /// The sessions of a connected SSH connection are lines below it; folding hides them.
    #[test]
    fn sessions_are_a_tree_below_their_connection() {
        let mut fx = Fx::new("");
        fx.open[0].children = vec![session("a", "top", false), session("b", "bash", true)];
        fx.open.push(open_row(true, false));
        let cx = fx.cx();
        let mut v = ConnView::default();
        assert_eq!(
            v.items(&cx),
            vec![
                OpenItem::Conn(0),
                OpenItem::Session(0, 0),
                OpenItem::Session(0, 1),
                OpenItem::Conn(1),
                OpenItem::Conn(2)
            ]
        );
        assert_eq!(v.len(&cx), 5);
        v.toggle_fold(&key("web", 22));
        assert_eq!(
            v.items(&cx),
            vec![OpenItem::Conn(0), OpenItem::Conn(1), OpenItem::Conn(2)]
        );
        v.toggle_fold(&key("web", 22));
        assert_eq!(v.items(&cx).len(), 5);
        // Texts: the program, "beendet" for an ended one; an open one is marked.
        let mut ended = session("c", "vim", false);
        ended.ended = true;
        assert_eq!(ended.text().de(), "vim (beendet)");
        assert_eq!(session("a", "top", false).text().de(), "top");
        assert_eq!(since_text(5).de(), "seit 5 s");
        assert_eq!(since_text(3 * 3600).de(), "seit 3 Std.");
        assert_eq!(since_text(90_000).de(), "seit 1 Tag");
        assert_eq!(since_text(400_000).de(), "seit 4 Tagen");
        assert_eq!(program_title("-bash"), "bash");
        assert_eq!(program_title("top -d 1"), "top -d 1");
        assert_eq!(program_title(""), "Shell");
    }

    /// A click attaches a new block to a session that is not open and jumps to one that is; keys and
    /// buttons follow the selected line.
    #[test]
    fn clicking_a_session_attaches_or_jumps() {
        let mut fx = Fx::new("");
        fx.open[0].children = vec![session("a", "top", false), session("b", "bash", true)];
        let cx = fx.cx();
        assert_eq!(fx.open[0].children[0].click(), SessionClick::Attach);
        assert_eq!(fx.open[0].children[1].click(), SessionClick::Jump);
        assert_eq!(
            fx.open[0].children[0].click_label().de(),
            "In neuem Block öffnen"
        );
        assert_eq!(fx.open[0].children[1].click_label().de(), "Zum Block");
        let mut v = ConnView::default();
        // Down to "top": Enter acts on it, the buttons name it, the connection's buttons stay.
        v.key(egui::Key::ArrowDown, NONE, &cx);
        assert_eq!(v.open_sel, 1);
        let b = v.buttons(&cx);
        let acts: Vec<BtnAct> = b.iter().map(|b| b.act).collect();
        assert_eq!(
            acts,
            vec![
                BtnAct::SessionOpen,
                BtnAct::SessionEnd,
                BtnAct::Disconnect,
                BtnAct::DisconnectAll
            ]
        );
        assert_eq!(b[0].label.de(), "In neuem Block öffnen");
        assert_eq!(
            v.key(egui::Key::Enter, NONE, &cx),
            Some(ConnCmd::SessionOpen {
                name: "web".into(),
                key: key("web", 22),
                id: "a".into()
            })
        );
        // The open one: "Zum Block".
        v.key(egui::Key::ArrowDown, NONE, &cx);
        assert_eq!(v.buttons(&cx)[0].label.de(), "Zum Block");
        // "Beenden" asks first; "Abbrechen" is the default; "Beenden" gives the command.
        assert_eq!(v.activate(BtnAct::SessionEnd, &cx), None);
        let c = v.confirm.clone().unwrap();
        assert!(
            c.text.de().contains("bash") && c.text.de().contains("web"),
            "{}",
            c.text.de()
        );
        assert_eq!(c.cursor, 1);
        assert_eq!(
            v.confirm_answer(true),
            Some(ConnCmd::SessionEnd {
                name: "web".into(),
                key: key("web", 22),
                id: "b".into()
            })
        );
        // Delete on a session ends it (asks), not the connection.
        v.key(egui::Key::Delete, NONE, &cx);
        assert!(matches!(
            v.confirm.as_ref().map(|c| &c.kind),
            Some(ConfirmKind::EndSession { .. })
        ));
    }

    /// When sessions come and go the selection stays on what it was on.
    #[test]
    fn the_selection_follows_its_line() {
        let mut fx = Fx::new("");
        fx.open[0].children = vec![session("a", "top", false), session("b", "bash", false)];
        let mut v = ConnView::default();
        {
            let cx = fx.cx();
            v.clamp(&cx);
            v.key(egui::Key::ArrowDown, NONE, &cx);
            v.key(egui::Key::ArrowDown, NONE, &cx);
            assert_eq!(v.selected_session(&cx).unwrap().1.id, "b");
        }
        // "a" ended and went: "b" moves up and stays selected.
        fx.open[0].children.remove(0);
        {
            let cx = fx.cx();
            v.clamp(&cx);
            assert_eq!(v.open_sel, 1);
            assert_eq!(v.selected_session(&cx).unwrap().1.id, "b");
        }
        // "b" is gone: the selection goes to its connection (not to the next connection).
        fx.open[0].children.clear();
        let cx = fx.cx();
        v.clamp(&cx);
        assert_eq!(v.open_sel, 0);
        assert!(v.selected_session(&cx).is_none());
        assert_eq!(v.selected_open(&cx).unwrap().title, "web");
    }

    /// The helper is only removed while no session runs: with sessions the question names them and offers to
    /// end them all first; without, it removes (asking the target again); unknown says so.
    #[test]
    fn the_removal_question_names_the_sessions() {
        let k = key("web", 22);
        let c = Confirm::remove_helper(
            "web",
            &k,
            "~/.tangram",
            Some(&["top".into(), "bash".into()]),
        );
        assert!(
            c.text.de().contains("2 dauerhafte Sitzungen") && c.text.de().contains("top, bash"),
            "{}",
            c.text.de()
        );
        assert!(
            c.text.de().contains("nur entfernen, wenn keine mehr läuft")
                && c.text.de().contains("~/.tangram"),
            "{}",
            c.text.de()
        );
        assert_eq!(c.ok_label.de(), "Alle beenden und entfernen");
        assert_eq!(c.cursor, 1, "Abbrechen is the default");
        let one = Confirm::remove_helper("web", &k, "~/.tangram", Some(&["top".into()]));
        assert!(
            one.text
                .de()
                .contains("läuft noch eine dauerhafte Sitzung (top)"),
            "{}",
            one.text.de()
        );
        let none = Confirm::remove_helper("web", &k, "~/.tangram", Some(&[]));
        assert!(
            none.text.de().contains("laufen dort nicht") && none.text.de().contains("wieder"),
            "{}",
            none.text.de()
        );
        assert_eq!(none.ok_label.de(), "Entfernen");
        let unknown = Confirm::remove_helper("web", &k, "~/.tangram", None);
        assert!(
            unknown.text.de().contains("nicht feststellen"),
            "{}",
            unknown.text.de()
        );
        for (confirm, mode) in [
            (c, RemoveMode::EndAll),
            (none, RemoveMode::IfIdle),
            (unknown, RemoveMode::Force),
        ] {
            let mut v = ConnView {
                confirm: Some(confirm),
                ..ConnView::default()
            };
            assert_eq!(
                v.confirm_answer(true),
                Some(ConnCmd::RemoveHelperNow {
                    name: "web".into(),
                    key: k.clone(),
                    mode
                })
            );
        }
    }

    /// The list of sessions takes the keys while it is shown; "Beenden" and "Alle beenden" ask first, Esc
    /// closes it.
    #[test]
    fn the_list_of_sessions_asks_before_ending() {
        use crate::sesslist::{PanelRow, SessionsPanel};
        let k = key("web", 22);
        let row = |id: &str| PanelRow {
            row: SessionRow {
                id: id.into(),
                title: "top".into(),
                since: since_text(5),
                open: false,
                ended: false,
                run_as: None,
            },
            started: Text::data("x"),
            attached: false,
        };
        let mut p = SessionsPanel::new("web".into(), k.clone(), Vec::new());
        p.rows = vec![row("a"), row("b")];
        let mut v = ConnView {
            sessions: Some(p),
            ..ConnView::default()
        };
        assert!(v.is_modal());
        let fx = Fx::new("");
        let cx = fx.cx();
        assert_eq!(v.key(egui::Key::Delete, egui::Modifiers::NONE, &cx), None);
        assert!(matches!(
            v.confirm.as_ref().map(|c| &c.kind),
            Some(ConfirmKind::EndSession { id, .. }) if id == "a"
        ));
        // The question has the keys: Esc cancels it, the list stays.
        assert_eq!(v.key(egui::Key::Escape, egui::Modifiers::NONE, &cx), None);
        assert!(v.confirm.is_none() && v.sessions.is_some());
        assert_eq!(v.panel_act(PanelAct::EndAll), None);
        let c = v.confirm.clone().unwrap();
        assert!(c.text.de().contains("Alle 2 dauerhaften Sitzungen auf web"));
        assert_eq!(
            v.confirm_answer(true),
            Some(ConnCmd::EndAllNow {
                name: "web".into(),
                key: k.clone()
            })
        );
        assert_eq!(v.key(egui::Key::Escape, egui::Modifiers::NONE, &cx), None);
        assert!(v.sessions.is_none() && !v.is_modal());
    }

    /// The choice of a tab (detached block) takes the keys; Enter gives the command for the chosen tab,
    /// Esc closes it; typed text does not reach the search below it.
    #[test]
    fn the_choice_of_a_tab_takes_the_keys() {
        use crate::tabchoice::{OpenWhat, TabChoice, TabDest};
        use tangram_layout::{TabId, WindowId};
        let fx = Fx::new("");
        let cx = fx.cx();
        let dest = |t: u64, active: bool| TabDest {
            window: WindowId(1),
            tab: Some(TabId(t)),
            window_tab: Some("Tab 1".into()),
            window_number: None,
            tab_label: format!("Tab {t}"),
            active,
        };
        let what = OpenWhat::Target(Target::Wsl("Debian".into()));
        let mut v = ConnView {
            section: Section::Manage,
            tab_choice: Some(TabChoice::new(
                what.clone(),
                vec![dest(1, true), dest(2, false)],
            )),
            ..ConnView::default()
        };
        assert!(v.is_modal());
        v.text("x");
        assert!(v.search.is_empty());
        assert_eq!(v.key(egui::Key::ArrowDown, NONE, &cx), None);
        assert_eq!(
            v.key(egui::Key::Enter, NONE, &cx),
            Some(ConnCmd::OpenIn {
                what: what.clone(),
                dest: dest(2, false)
            })
        );
        assert!(v.tab_choice.is_none());
        v.tab_choice = Some(TabChoice::new(what, vec![dest(1, true)]));
        assert_eq!(v.key(egui::Key::Escape, NONE, &cx), None);
        assert!(v.tab_choice.is_none() && !v.is_modal());
    }

    #[test]
    fn background_work_of_a_connection_without_blocks_can_be_cancelled() {
        let mut fx = Fx::new("");
        let mut v = ConnView::default();
        let acts = |v: &ConnView, fx: &Fx| -> Vec<BtnAct> {
            v.buttons(&fx.cx()).iter().map(|b| b.act).collect()
        };
        // With a block the work is not "in the background": no extra button.
        fx.open[0].background.transfers = 2;
        assert!(!fx.open[0].in_background());
        assert!(!acts(&v, &fx).contains(&BtnAct::CancelBackground));
        assert_eq!(v.activate(BtnAct::CancelBackground, &fx.cx()), None);
        // The last block closed: the connection stays for its transfers, which can be cancelled here.
        fx.open[0].blocks = 0;
        assert!(fx.open[0].in_background());
        assert_eq!(
            acts(&v, &fx),
            vec![
                BtnAct::OpenBlock,
                BtnAct::Reconnect,
                BtnAct::CancelBackground,
                BtnAct::Disconnect,
                BtnAct::DisconnectAll
            ]
        );
        let b = v.buttons(&fx.cx());
        assert_eq!(b[2].label.de(), "2 Übertragungen abbrechen");
        assert_eq!(b[2].label.en(), "Cancel 2 transfers");
        assert_eq!(
            v.activate(BtnAct::CancelBackground, &fx.cx()),
            Some(ConnCmd::CancelBackground(key("web", 22)))
        );
        // Only the helper being installed.
        // Cancelled already: shown until they removed their files, the button is off.
        fx.open[0].background.cancelled = true;
        assert!(!v.buttons(&fx.cx())[2].enabled);
        fx.open[0].background = Background {
            transfers: 0,
            installing: true,
            cancelled: false,
        };
        assert!(v.buttons(&fx.cx())[2].enabled);
        assert_eq!(v.buttons(&fx.cx())[2].label.de(), "Installation abbrechen");
        // Nothing left: closes as usual, no button.
        fx.open[0].background = Background::default();
        assert!(!acts(&v, &fx).contains(&BtnAct::CancelBackground));
    }

    #[test]
    fn open_section_keys() {
        let fx = Fx::new("");
        let cx = fx.cx();
        let mut v = ConnView::default();
        // Enter opens the selected connection in a new block.
        assert!(matches!(
            v.key(egui::Key::Enter, NONE, &cx),
            Some(ConnCmd::OpenBlock(Target::Ssh { .. }))
        ));
        v.key(egui::Key::ArrowDown, NONE, &cx);
        assert_eq!(v.open_sel, 1);
        v.key(egui::Key::ArrowDown, NONE, &cx);
        assert_eq!(v.open_sel, 1, "stops at the end");
        // The second one is not live: "Trennen" is off, Tab skips it.
        let b = v.buttons(&cx);
        assert!(!b[2].enabled);
        assert!(b[3].enabled, "Alle trennen: one connection is live");
        v.key(egui::Key::Tab, NONE, &cx);
        assert_eq!(v.focus, Focus::Buttons(0));
        v.key(egui::Key::Tab, NONE, &cx);
        assert_eq!(v.focus, Focus::Buttons(1));
        v.key(egui::Key::Tab, NONE, &cx);
        assert_eq!(v.focus, Focus::Buttons(3));
        assert_eq!(
            v.key(egui::Key::Enter, NONE, &cx),
            Some(ConnCmd::DisconnectAll)
        );
        v.key(egui::Key::Tab, NONE, &cx);
        assert_eq!(v.focus, Focus::List);
        v.key(egui::Key::Tab, egui::Modifiers::SHIFT, &cx);
        assert_eq!(v.focus, Focus::Buttons(3));
        assert_eq!(v.key(egui::Key::Escape, NONE, &cx), None);
        assert_eq!(v.focus, Focus::List);
        // Right switches to "Verwalten" and asks for the WSL list.
        assert_eq!(
            v.key(egui::Key::ArrowRight, NONE, &cx),
            Some(ConnCmd::RefreshWsl)
        );
        assert_eq!(v.section, Section::Manage);
        assert_eq!(v.key(egui::Key::ArrowLeft, NONE, &cx), None);
        assert_eq!(v.section, Section::Open);
    }

    /// The arrows walk through Offen, Verwalten and Geheimnisse; without the tab they stop at Verwalten.
    #[test]
    fn arrows_reach_the_secrets_tab() {
        let fx = Fx::new("");
        let cx = fx.cx();
        let mut v = ConnView::default();
        v.key(egui::Key::ArrowRight, NONE, &cx);
        v.key(egui::Key::ArrowRight, NONE, &cx);
        assert_eq!(v.section, Section::Secrets);
        v.key(egui::Key::ArrowRight, NONE, &cx);
        assert_eq!(v.section, Section::Secrets);
        // In the tab only the left arrow is the view's.
        assert_eq!(v.key(egui::Key::Enter, NONE, &cx), None);
        v.key(egui::Key::ArrowLeft, NONE, &cx);
        assert_eq!(v.section, Section::Manage);
        let mut w = ConnView {
            no_secrets_tab: true,
            ..ConnView::default()
        };
        w.key(egui::Key::ArrowRight, NONE, &cx);
        w.key(egui::Key::ArrowRight, NONE, &cx);
        assert_eq!(w.section, Section::Manage);
    }

    #[test]
    fn manage_section_keys() {
        let all = Fx::new("");
        let mut v = ConnView::default();
        v.set_section(Section::Manage);
        // Typing searches; the first match is selected.
        v.text("bui");
        assert_eq!(v.search, "bui");
        let fx = Fx::new(&v.search);
        let cx = fx.cx();
        assert_eq!(v.selected_manage(&cx).unwrap().entry.name, "build");
        // Own: "Löschen" asks first, "Abbrechen" is the default.
        assert_eq!(v.key(egui::Key::Delete, NONE, &cx), None);
        let c = v.confirm.as_ref().unwrap();
        assert_eq!(c.kind, ConfirmKind::Delete("build".into()));
        assert_eq!(c.cursor, 1);
        assert_eq!(v.key(egui::Key::Enter, NONE, &cx), None, "Enter cancels");
        assert!(v.confirm.is_none());
        v.key(egui::Key::Delete, NONE, &cx);
        v.key(egui::Key::Tab, NONE, &cx);
        assert_eq!(
            v.key(egui::Key::Enter, NONE, &cx),
            Some(ConnCmd::Delete("build".into()))
        );

        // ssh_config host: deleting is off, editing opens the form.
        v.search.clear();
        let fx = Fx::new("web");
        let cx = fx.cx();
        v.manage_sel = 0;
        let b = v.buttons(&cx);
        assert!(!b[4].enabled);
        assert!(b[2].enabled);
        assert_eq!(v.activate(BtnAct::Edit, &cx), None);
        assert!(v.form.as_ref().unwrap().name_locked());
        // Esc leaves the form.
        v.key(egui::Key::Escape, NONE, &cx);
        assert!(v.form.is_none());

        // db: ssh_config + own: "Abweichungen entfernen".
        let fx = Fx::new("db");
        let cx = fx.cx();
        let b = v.buttons(&cx);
        assert_eq!(b[4].act, BtnAct::RemoveOverrides);
        assert!(b[4].enabled);
        assert_eq!(v.activate(BtnAct::RemoveOverrides, &cx), None);
        assert_eq!(
            v.confirm_answer(true),
            Some(ConnCmd::RemoveOverrides("db".into()))
        );

        // RDP: "Verbinden" opens an RDP block, Enter too.
        let fx = Fx::new("pc01");
        let cx = fx.cx();
        let b = v.buttons(&cx);
        assert_eq!(b[3].act, BtnAct::Connect);
        assert!(b[3].enabled, "Verbinden");
        assert!(b[2].enabled, "Bearbeiten (RDP)");
        assert_eq!(
            v.activate(BtnAct::Connect, &cx),
            Some(ConnCmd::OpenBlock(Target::Rdp("pc01".into())))
        );
        assert_eq!(
            v.key(egui::Key::Enter, NONE, &cx),
            Some(ConnCmd::OpenBlock(Target::Rdp("pc01".into())))
        );
        let _ = all;
    }

    /// The fixture with tags: web has two, db one, build one, the others none.
    fn tagged(search: &str) -> Fx {
        let mut fx = Fx::new("");
        for it in &mut fx.it {
            it.entry.tags = match it.entry.name.as_str() {
                "web" => vec!["kundeA".into(), "prod".into()],
                "db" => vec!["Prod".into()],
                "build" => vec!["kundeA".into()],
                _ => Vec::new(),
            };
        }
        fx.vis = filter_manage(&fx.it, search);
        fx
    }

    fn select_tag(v: &mut ConnView, cx: &ListCtx, tag: &str) {
        let at = v
            .manage_rows(cx)
            .iter()
            .position(|r| matches!(r, MRow::Tag { name, .. } if name == tag))
            .unwrap();
        v.manage_sel = at;
    }

    #[test]
    fn a_tag_row_opens_all_with_it_and_asks_for_a_big_tag() {
        let fx = tagged("");
        let cx = fx.cx();
        let mut v = ConnView::default();
        v.set_section(Section::Manage);
        select_tag(&mut v, &cx, "kundeA");
        let acts: Vec<BtnAct> = v.buttons(&cx).iter().map(|b| b.act).collect();
        assert!(acts.contains(&BtnAct::OpenAll) && acts.contains(&BtnAct::ToggleTag));
        assert!(
            !acts.contains(&BtnAct::Delete),
            "a tag is removed by clearing it from the connections"
        );
        match v.activate(BtnAct::OpenAll, &cx) {
            Some(ConnCmd::OpenAll { targets }) => {
                let names: Vec<String> = targets
                    .iter()
                    .map(|t| match t {
                        Target::Ssh { name, .. } => name.clone(),
                        other => format!("{other:?}"),
                    })
                    .collect();
                assert_eq!(names, vec!["web", "build"], "list order");
            }
            other => panic!("{other:?}"),
        }
        // More than the threshold: a question with the number first.
        let many: Vec<Target> = (0..=OPEN_ALL_ASK_ABOVE)
            .map(|i| Target::Wsl(format!("d{i}")))
            .collect();
        v.confirm = Some(Confirm::open_tag("kundeA", many.clone()));
        let text = v.confirm.as_ref().unwrap().text.de();
        assert!(
            text.contains("Alle 9 Verbindungen") && text.contains("„kundeA“"),
            "{text}"
        );
        assert!(v.confirm_answer(false).is_none());
        v.confirm = Some(Confirm::open_tag("kundeA", many.clone()));
        assert_eq!(
            v.confirm_answer(true),
            Some(ConnCmd::OpenAll { targets: many })
        );
    }

    #[test]
    fn enter_folds_a_tag_and_the_search_finds_tags() {
        let fx = tagged("");
        let cx = fx.cx();
        let mut v = ConnView::default();
        v.set_section(Section::Manage);
        let before = v.len(&cx);
        select_tag(&mut v, &cx, "prod");
        assert!(v.key(egui::Key::Enter, NONE, &cx).is_none());
        assert!(v.folded_tags.contains("prod"));
        assert_eq!(v.len(&cx), before - 2, "web and db are hidden in prod");
        v.key(egui::Key::Enter, NONE, &cx);
        assert_eq!(v.len(&cx), before);
        // `#pr` finds the connections with such a tag and opens folded sections.
        let found = tagged("#pr");
        let names: Vec<&str> = found
            .vis
            .iter()
            .map(|&i| found.it[i].entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["web", "db"]);
        v.folded_tags.insert("prod".into());
        v.search = "#pr".into();
        let cx = found.cx();
        assert_eq!(v.manage_rows(&cx).len(), 3, "one section, two connections");
        // Two tags are an OR.
        let both = tagged("#prod #kundea");
        assert_eq!(both.vis.len(), 3);
    }

    #[test]
    fn the_tags_go_through_the_forms_and_old_entries_have_none() {
        let fx = tagged("");
        let cx = fx.cx();
        let mut v = ConnView::default();
        v.set_section(Section::Manage);
        // SSH form: split on save, suggestions offered while typing.
        let mut f = EditForm::new_entry().with_tags(cx.tags());
        f.fields[0].value = "srv".into();
        let g = f.fields.iter_mut().find(|x| x.id == FieldId::Tags).unwrap();
        g.value = " kundeA, #prod  Test ".into();
        assert_eq!(
            f.validate(&vctx()).unwrap().tags,
            vec!["kundeA".to_owned(), "prod".into(), "Test".into()]
        );
        f.fields
            .iter_mut()
            .find(|x| x.id == FieldId::Tags)
            .unwrap()
            .value = "kundeA pr".into();
        assert_eq!(f.tag_suggestions(), vec!["prod".to_owned()]);
        f.fields
            .iter_mut()
            .find(|x| x.id == FieldId::Tags)
            .unwrap()
            .value = "  ".into();
        assert!(f.validate(&vctx()).unwrap().tags.is_empty());
        // An entry of the file shows its tags in the field; one without tags an empty field.
        let mut c = fx.c.clone();
        c.own
            .ssh
            .iter_mut()
            .find(|e| e.name == "build")
            .unwrap()
            .tags = vec!["kundeA".into(), "prod".into()];
        let build = fx.it.iter().find(|i| i.entry.name == "build").unwrap();
        assert_eq!(
            EditForm::edit(&build.entry, &c).value(FieldId::Tags),
            "kundeA prod"
        );
        assert_eq!(EditForm::edit(&build.entry, &fx.c).value(FieldId::Tags), "");
        // WSL: only the tags.
        let wsl = fx.it.iter().find(|i| i.entry.name == "Ubuntu").unwrap();
        let mut form = EditForm::edit_wsl(&wsl.entry, None);
        assert!(form.name_locked());
        form.fields[1].value = "kundeB,dev".into();
        v.form = Some(form);
        assert_eq!(
            v.save_form(&cx),
            Some(ConnCmd::SaveWsl {
                name: "Ubuntu".into(),
                tags: vec!["kundeB".into(), "dev".into()],
                open_in_tab: None,
            })
        );
    }

    #[test]
    fn saving_goes_through_the_form() {
        let fx = Fx::new("");
        let cx = fx.cx();
        let mut v = ConnView::default();
        v.set_section(Section::Manage);
        assert_eq!(v.activate(BtnAct::New, &cx), None);
        v.text("srv");
        // 18 fields (12 + the tags + the two helper settings + the two durable settings + where blocks open).
        for _ in 0..17 {
            v.key(egui::Key::Enter, NONE, &cx);
        }
        // Enter on the last field saves.
        match v.key(egui::Key::Enter, NONE, &cx) {
            Some(ConnCmd::Save {
                entry,
                original,
                remove,
            }) => {
                assert_eq!(entry.name, "srv");
                assert_eq!(original, None);
                assert!(!remove);
            }
            other => panic!("{other:?}"),
        }
        assert!(v.form.is_some(), "stays open until the write worked");
    }

    #[test]
    fn spreading_the_connections_onto_tabs_is_offered_when_the_window_has_blocks() {
        let fx = Fx::new("");
        let mut cx = fx.cx();
        let mut v = ConnView::default();
        let acts = |v: &ConnView, cx: &ListCtx| -> Vec<BtnAct> {
            v.buttons(cx).iter().map(|b| b.act).collect()
        };
        assert!(!acts(&v, &cx).contains(&BtnAct::Spread));
        cx.spread = true;
        let a = acts(&v, &cx);
        assert_eq!(a.last(), Some(&BtnAct::Spread));
        let b = v.buttons(&cx);
        let spread = b.iter().find(|b| b.act == BtnAct::Spread).unwrap();
        assert!(spread.enabled && !spread.danger);
        assert_eq!(spread.label.de(), "Verbindungen auf Tabs verteilen");
        assert_eq!(v.activate(BtnAct::Spread, &cx), Some(ConnCmd::Spread));
        // Also below a selected session of the tree.
        v.key(egui::Key::ArrowDown, NONE, &cx);
        assert_eq!(acts(&v, &cx).last(), Some(&BtnAct::Spread));
    }
}
