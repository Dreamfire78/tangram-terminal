//! Rows of the connections block: what an action works on, the lines of "Offen" (connections, their blocks and sessions) and of "Verwalten" (all connections with source chips and details), and the filter.

use super::{BtnAct, tags, team_file};
use crate::picker::Choice;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use tangram_config::{
    ConnectionEntry, ConnectionKind, ConnectionSource, Connections, ShellProfile, WslDistribution,
};
use tangram_i18n::{Text, t};
use tangram_ssh::{ConnState, ConnectionKey};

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
    /// The user of the innermost shell of `tt sudo` / `tt su` in it (only for the chip).
    pub shell: Option<tangram_layout::RunAs>,
}

impl SessionRow {
    /// The user the chip names.
    pub fn user(&self) -> Option<&tangram_layout::RunAs> {
        self.shell.as_ref().or(self.run_as.as_ref())
    }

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

/// The title of a session whose program is not known by name.
pub(crate) const SHELL_TITLE: &str = "Shell";

/// What the program in a session is called when no block shows it: `-bash` (a login shell) is "bash".
pub(crate) fn program_title(command: &str) -> String {
    let t = command.trim().trim_start_matches('-');
    if t.is_empty() {
        SHELL_TITLE.to_owned()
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
        ConnectionSource::Putty => t::putty::chip_putty(),
        ConnectionSource::SuperPutty => t::putty::chip_superputty(),
        ConnectionSource::Linked => t::linked::chip(),
    }
}

/// The longest name of a block that fits a source chip; longer ones end with an ellipsis (the tooltip has the whole).
const CHIP_NAME_MAX: usize = 18;

/// The source chip of a list line ([`chip_text`]); a connection of a linked file carries the name of its block, so
/// the flat list and the search show which file it comes from.
pub(crate) fn entry_chip(entry: &ConnectionEntry) -> Text {
    match (&entry.file, entry.source) {
        (Some(f), ConnectionSource::Linked) => Text::data(shorten_name(&f.name, CHIP_NAME_MAX)),
        _ => chip_text(entry.source),
    }
}

/// `name` cut to at most `max` characters, ending with an ellipsis when it was cut.
fn shorten_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_owned();
    }
    let mut out: String = name.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The head of the block of a linked connection file in the lists: its name, whether it is folded, and what to
/// say when its connections are not current.
#[derive(Debug, Clone)]
pub(crate) struct FileHead {
    /// Number of connections read from the file.
    pub count: usize,
    /// The file's id (lower case).
    pub id: String,
    /// The name of the block.
    pub name: String,
    pub folded: bool,
    /// Why the connections shown are not current ("nicht erreichbar, Stand von …"); `None`: they are.
    pub state: Option<Text>,
    /// The state is a problem (shown as a warning), not just "being read".
    pub problem: bool,
    /// The details for the tooltip of the head (path, problem).
    pub tip: Option<Text>,
    /// What else the head tells about the file.
    pub extra: HeadExtra,
}

/// Whether the program may change a linked file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum FileAccess {
    /// "Allow changes" is off: the file is only read.
    #[default]
    ReadOnly,
    /// "Allow changes" is on and the file can be written.
    Changeable,
    /// "Allow changes" is on, but the file is write-protected for this user.
    Protected,
}

/// What the head of a block shows besides name, count and state.
#[derive(Debug, Clone, Default)]
pub(crate) struct HeadExtra {
    pub access: FileAccess,
    /// Entries of the file that were left out (a warning chip).
    pub skipped: usize,
    /// Tooltip lines about what was left out or ignored in the file.
    pub notes: Vec<Text>,
    /// An empty block with a problem: why, and where to look (shown in the head).
    pub reason: Option<Text>,
}

/// One line of the "Verwalten" section.
#[derive(Debug, Clone)]
pub(crate) struct ManageItem {
    pub entry: ConnectionEntry,
    /// Dim text next to the name: target of an SSH host, kind of the others.
    pub detail: Text,
    /// An SSH host with a remembered password: "Passwort gemerkt", "Vergessen".
    pub remembered: bool,
    /// A session of PuTTY or SuperPuTTY: what connecting to it leaves out (tooltip of the row).
    pub unused: Vec<Text>,
    /// A connection of a linked file with own overrides in `connections.toml`.
    pub overridden: bool,
}

impl ManageItem {
    /// The entries of the context menu of the row, first the usual commands: connect (here, in a new tab), edit,
    /// duplicate, delete (or remove the overrides), forget the password. The menu of an SSH connection adds the
    /// durable sessions and the helper below.
    pub fn menu_acts(&self) -> Vec<BtnAct> {
        let ssh = self.entry.kind == ConnectionKind::Ssh;
        let rdp = self.entry.kind == ConnectionKind::Rdp;
        let own = self.entry.source == ConnectionSource::Own;
        let mut v = vec![BtnAct::Connect, BtnAct::ConnectNewTab];
        if self.entry.source.is_foreign() {
            // PuTTY and SuperPuTTY are only read: no edit, duplicate or delete, but take over.
            v.push(BtnAct::Adopt);
            return v;
        }
        if self.entry.source == ConnectionSource::Linked {
            // A connection of a linked file: the form edits the own overrides (the file itself is never changed
            // here), "Duplizieren" makes an own connection, only the overrides can be deleted.
            if ssh || rdp {
                v.push(BtnAct::Edit);
                v.push(BtnAct::Duplicate);
            }
            if self.overridden {
                v.push(BtnAct::RemoveOverrides);
            }
            if (ssh || rdp) && self.remembered {
                v.push(BtnAct::ForgetPassword);
            }
            return v;
        }
        if ssh || rdp || self.entry.kind == ConnectionKind::Wsl {
            v.push(BtnAct::Edit);
        }
        if (ssh || rdp) && own {
            v.push(BtnAct::Duplicate);
            v.push(BtnAct::Delete);
        }
        if ssh && self.entry.source == ConnectionSource::SshConfigWithOverrides {
            v.push(BtnAct::RemoveOverrides);
        }
        if (ssh || rdp) && self.remembered {
            v.push(BtnAct::ForgetPassword);
        }
        v
    }

    /// [`Self::menu_acts`] with what depends on the linked files: an own SSH or RDP connection can be copied into
    /// a connection file; a connection of a file that may be changed can be deleted for everyone ("Bearbeiten"
    /// offers both ways in its form).
    pub fn menu_acts_in(&self, connections: &Connections) -> Vec<BtnAct> {
        let mut v = self.menu_acts();
        let ssh_or_rdp = matches!(self.entry.kind, ConnectionKind::Ssh | ConnectionKind::Rdp);
        if ssh_or_rdp && self.entry.source == ConnectionSource::Own {
            let at = v
                .iter()
                .position(|a| *a == BtnAct::Delete)
                .unwrap_or(v.len());
            v.insert(at, BtnAct::CopyToFile);
        }
        if team_file::writable_team_entry(self, connections).is_some() {
            let at = v
                .iter()
                .position(|a| *a == BtnAct::Duplicate)
                .map_or(v.len(), |i| i + 1);
            v.insert(at, BtnAct::Delete);
        }
        v
    }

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

/// `user@host[:port]` of an SSH connection (no user: just the host; the port only when it is not 22).
pub(crate) fn ssh_target_label(user: &str, host: &str, port: u16) -> String {
    let user = if user.is_empty() {
        String::new()
    } else {
        format!("{user}@")
    };
    let port = if port == 22 {
        String::new()
    } else {
        format!(":{port}")
    };
    format!("{user}{host}{port}")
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
                    // User, host and port are data.
                    Ok(h) => Text::data(ssh_target_label(&h.user, &h.hostname, h.port)),
                    Err(_) => t::conn::detail_unresolvable(),
                },
                ConnectionKind::Rdp => rdp_detail(connections.find_rdp(&entry.id).as_ref()),
                ConnectionKind::Wsl => t::conn::detail_wsl(),
                ConnectionKind::Local => t::conn::detail_local(),
            };
            let unused = connections.foreign_unused(&entry.id);
            let overridden = entry.source == ConnectionSource::Linked
                && match entry.kind {
                    ConnectionKind::Ssh => connections.own.find_ssh(&entry.id).is_some(),
                    ConnectionKind::Rdp => connections
                        .own
                        .rdp
                        .iter()
                        .any(|r| r.name.eq_ignore_ascii_case(&entry.id)),
                    _ => false,
                };
            ManageItem {
                entry,
                detail,
                remembered: false,
                unused,
                overridden,
            }
        })
        .collect()
}

/// The lines of `unused` as one tooltip text (`None`: nothing to say).
pub(crate) fn unused_tip(unused: &[Text]) -> Option<Text> {
    (!unused.is_empty()).then(|| {
        Text::data(
            unused
                .iter()
                .map(|t| t.resolve())
                .collect::<Vec<_>>()
                .join("\n"),
        )
    })
}

/// Detail text of an RDP entry: `RDP · [domain\]user@host[:port]`.
pub(super) fn rdp_detail(r: Option<&tangram_config::OwnRdp>) -> Text {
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

/// Marks the RDP entries with a remembered password (`has(name)`), like [`mark_remembered`]. The password of a
/// connection of a linked file is stored with its target (`rdp_secret_name`): one remembered for another target
/// does not count.
pub(crate) fn mark_remembered_rdp(
    items: &mut [ManageItem],
    connections: &Connections,
    mut has: impl FnMut(&str) -> bool,
) {
    for it in items.iter_mut() {
        if it.entry.kind != ConnectionKind::Rdp {
            continue;
        }
        let name = rdp_store_name(connections, &it.entry.id);
        if has(&name) {
            it.remembered = true;
            it.detail = t::conn::detail_remembered(it.detail.clone());
        }
    }
}

/// The name the remembered password of RDP connection `id` is stored under: its name, for a connection of a linked
/// file its id with its current target (`tangram_config::rdp_secret_name`).
pub(crate) fn rdp_store_name(connections: &Connections, id: &str) -> String {
    if tangram_config::is_linked_id(id) {
        connections
            .find_rdp(id)
            .map_or_else(|| id.to_owned(), |e| tangram_config::rdp_secret_name(&e))
    } else {
        id.to_owned()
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
    tags::filter(items, filter, |it| match &it.entry.file {
        // A connection of a linked file is also found by the name of the file.
        Some(f) => format!("{} {}", entry_chip(&it.entry).resolve(), f.name),
        None => entry_chip(&it.entry).resolve(),
    })
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
