//! Connection picker (`block:shell`, Alt+G): one list over the
//! block, grouped into local shells, WSL distributions and SSH hosts (`~/.ssh/config` and
//! `connections.toml`). Typing filters; a typed `user@host[:port]` (or a host name nothing matches) can be
//! connected directly.
//! Arrows move, Enter takes the selected entry (the block restarts with it), Esc or a click
//! outside closes the list.

use eframe::egui::{self, Align2, FontFamily, FontId, Id, Rect, Sense, Stroke, pos2, vec2};
use tangram_config::{
    ConnectionEntry, ConnectionKind, ConnectionSource, Key, OwnRdp, ShellProfile, WslDistribution,
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;
use tangram_layout::{BlockSpec, Connection};

use crate::fit;
use crate::style::{self, Tone};
use crate::view::scrollbar::ScrollBar;
use crate::view::ui::{DIM, DIM_SELECTED, HOVER, PANEL, PANEL_BORDER, SELECTED, TEXT};

/// Height of an entry and of a group header (also the tab choice of the connections block).
pub(crate) const ROW_H: f32 = 24.0;
pub(crate) const HEADER_ROW_H: f32 = 20.0;
/// Height of the footer line with the keys.
const FOOT_H: f32 = 22.0;

/// What the user picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// A local shell profile (ID).
    Local(String),
    /// A local shell profile (ID) as administrator (Windows).
    LocalAdmin(String),
    /// A WSL distribution (name).
    Wsl(String),
    /// An SSH host: alias, or a typed `user@host[:port]` (`typed`: remember it once connected).
    Ssh { name: String, typed: bool },
    /// An RDP target: name of the `[[rdp]]` entry.
    Rdp(String),
    /// A typed `rdp://[user@]host[:port]`: the input as typed. The app resolves it to an existing
    /// entry or opens the block with a new one that is saved once the connection works.
    RdpNew(String),
    /// Several connections at once ("Alle n Treffer öffnen", only with a `#tag` filter): the app asks for the tab.
    Many(Vec<Choice>),
}

impl Choice {
    /// The entry a block shows now (marked in the list).
    #[cfg(test)]
    pub fn of_spec(spec: Option<&BlockSpec>) -> Option<Choice> {
        match spec? {
            BlockSpec::Terminal {
                profile,
                connection,
                admin,
                ..
            } => Some(match connection {
                Connection::Local if *admin => Choice::LocalAdmin(profile.clone()),
                Connection::Local => Choice::Local(profile.clone()),
                Connection::Wsl { distro } => Choice::Wsl(distro.clone()),
                Connection::Ssh { name } => Choice::Ssh {
                    name: name.clone(),
                    typed: false,
                },
            }),
            BlockSpec::Rdp { connection } => Some(Choice::Rdp(connection.clone())),
            BlockSpec::Connections { .. }
            | BlockSpec::Directory { .. }
            | BlockSpec::System { .. }
            | BlockSpec::Processes { .. }
            | BlockSpec::Log { .. }
            | BlockSpec::Stream { .. }
            | BlockSpec::File { .. }
            | BlockSpec::Unknown => None,
        }
    }

    fn same_entry(&self, other: &Choice) -> bool {
        match (self, other) {
            (Choice::Local(a), Choice::Local(b)) => a == b,
            (Choice::LocalAdmin(a), Choice::LocalAdmin(b)) => a == b,
            (Choice::Wsl(a), Choice::Wsl(b)) => a.eq_ignore_ascii_case(b),
            (Choice::Ssh { name: a, .. }, Choice::Ssh { name: b, .. }) => a.eq_ignore_ascii_case(b),
            (Choice::Rdp(a), Choice::Rdp(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }
}

/// Spec of a new block after choosing `choice` in the picker of a terminal widget: a local shell
/// starts in the widget's folder (if any), a remote connection in its home folder.
pub fn new_block_spec(cwd: Option<&str>, choice: &Choice) -> BlockSpec {
    if let Choice::Rdp(connection) = choice {
        return BlockSpec::Rdp {
            connection: connection.clone(),
        };
    }
    let template =
        BlockSpec::terminal("").with_cwd(cwd.filter(|c| !c.trim().is_empty()).map(str::to_owned));
    spec_for(Some(&template), choice)
}

/// The block's spec after choosing `choice`: the block keeps its zoom; a local shell keeps the
/// working directory, a remote connection starts in its home folder. The local profile is kept
/// for switching back.
pub fn spec_for(current: Option<&BlockSpec>, choice: &Choice) -> BlockSpec {
    if let Choice::Rdp(connection) = choice {
        return BlockSpec::Rdp {
            connection: connection.clone(),
        };
    }
    let (profile, cwd, zoom_percent) = match current {
        Some(BlockSpec::Terminal {
            profile,
            cwd,
            zoom_percent,
            ..
        }) => (profile.clone(), cwd.clone(), *zoom_percent),
        _ => (String::new(), None, tangram_layout::DEFAULT_ZOOM_PERCENT),
    };
    match choice {
        Choice::Local(id) | Choice::LocalAdmin(id) => BlockSpec::terminal(id.clone())
            .with_cwd(cwd)
            .with_zoom(zoom_percent)
            .with_admin(matches!(choice, Choice::LocalAdmin(_))),
        Choice::Wsl(distro) => BlockSpec::terminal(profile)
            .with_connection(Connection::Wsl {
                distro: distro.clone(),
            })
            .with_zoom(zoom_percent),
        Choice::Ssh { name, .. } => BlockSpec::terminal(profile)
            .with_connection(Connection::Ssh {
                name: name.trim().to_owned(),
            })
            .with_zoom(zoom_percent),
        // Handled above (a typed one is resolved to an entry by the app before a block opens).
        Choice::Rdp(_) | Choice::RdpNew(_) | Choice::Many(_) => BlockSpec::Unknown,
    }
}

/// Group of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// The typed `user@host[:port]`.
    Typed,
    /// The typed `rdp://[user@]host[:port]`.
    TypedRdp,
    Local,
    Wsl,
    Ssh,
    Rdp,
    /// The entry "Alle n Treffer öffnen" (no header of its own).
    Many,
    /// The head of the block of a linked connection file (a header itself; its connections follow it).
    File,
}

impl Group {
    /// Font Awesome name of the group's icon.
    fn icon(self) -> &'static str {
        match self {
            Group::Typed => "plus",
            Group::TypedRdp => "plus",
            Group::Local => "terminal",
            Group::Wsl => "linux",
            Group::Ssh => "server",
            Group::Rdp => "desktop",
            Group::Many => "layer-group",
            Group::File => "file-lines",
        }
    }

    fn title(self) -> Text {
        match self {
            Group::Typed => t::picker::group_typed(),
            Group::TypedRdp => t::picker::group_typed_rdp(),
            Group::Local => t::picker::group_local(),
            Group::Wsl => t::picker::group_wsl(),
            Group::Ssh => t::picker::group_ssh(),
            Group::Rdp => t::picker::group_rdp(),
            Group::Many => t::picker::group_many(),
            Group::File => t::linked::section_files(),
        }
    }
}

/// One entry of the list.
#[derive(Debug, Clone)]
pub struct Item {
    pub group: Group,
    pub choice: Choice,
    /// The shell runs as administrator (an entry "… als Administrator" or a profile with `admin`): the red chip
    /// of the block header instead of the detail.
    pub admin: bool,
    /// Name of the profile, distribution or host (data), or a label of a typed entry.
    pub name: Text,
    /// Small text on the right (profile ID, source of an SSH host, ...).
    pub detail: Text,
    /// The tags of the connection (empty: none). Shown as chips before the detail; `#tag` filters by them.
    pub tags: Vec<String>,
    /// Tooltip of the row (a session of PuTTY or SuperPuTTY: what connecting to it leaves out).
    pub tip: Option<Text>,
    /// The head of the block of the linked file of this id (not a connection: Enter or a click folds the block).
    pub head: Option<String>,
}

/// All entries: local shells, WSL distributions, SSH hosts and RDP targets.
pub fn items(
    shells: &[ShellProfile],
    default_shell: Option<&str>,
    wsl: &[WslDistribution],
    entries: &[ConnectionEntry],
    rdp: &[OwnRdp],
) -> Vec<Item> {
    let mut out: Vec<Item> = shells
        .iter()
        .map(|p| Item {
            group: Group::Local,
            choice: Choice::Local(p.id.clone()),
            admin: p.admin && crate::admin::supported(),
            name: Text::data(p.name.clone()),
            // No profile ID (it is for the configuration file; it still filters): "Default" marks the
            // shell chosen in the settings.
            detail: if default_shell == Some(p.id.as_str()) {
                t::picker::detail_default()
            } else {
                Text::data(String::new())
            },
            tags: Vec::new(),
            tip: None,
            head: None,
        })
        .collect();
    out.extend(wsl.iter().map(|d| Item {
        group: Group::Wsl,
        choice: Choice::Wsl(d.name.clone()),
        admin: false,
        name: Text::data(d.name.clone()),
        detail: if d.is_default {
            t::picker::detail_default()
        } else {
            Text::data(String::new())
        },
        tags: Vec::new(),
        tip: None,
        head: None,
    }));
    out.extend(
        entries
            .iter()
            .filter(|e| e.kind == ConnectionKind::Ssh)
            .map(|e| Item {
                group: Group::Ssh,
                choice: Choice::Ssh {
                    name: e.id.clone(),
                    typed: false,
                },
                admin: false,
                name: Text::data(e.name.clone()),
                detail: match e.source {
                    ConnectionSource::SshConfig => t::picker::detail_ssh_config(),
                    ConnectionSource::SshConfigWithOverrides => t::picker::detail_ssh_config_own(),
                    ConnectionSource::Putty => t::putty::chip_putty(),
                    ConnectionSource::SuperPutty => t::putty::chip_superputty(),
                    // The name of the linked connection file it comes from.
                    ConnectionSource::Linked => {
                        Text::data(e.file.as_ref().map(|f| f.name.clone()).unwrap_or_default())
                    }
                    _ => t::picker::detail_own(),
                },
                tags: e.tags.clone(),
                tip: None,
                head: None,
            }),
    );
    out.extend(rdp_items(rdp));
    out
}

/// For each local shell an entry "… als Administrator" (only where admin shells exist). A profile that
/// always runs as administrator has none: its own entry is that already.
pub fn admin_items(shells: &[ShellProfile]) -> Vec<Item> {
    shells
        .iter()
        .filter(|p| !p.admin)
        .map(|p| Item {
            group: Group::Local,
            choice: Choice::LocalAdmin(p.id.clone()),
            admin: true,
            name: t::admin::picker_entry(Text::data(p.name.clone())),
            // The red chip stands where the ID would (the ID still filters).
            detail: Text::data(String::new()),
            tags: Vec::new(),
            tip: None,
            head: None,
        })
        .collect()
}

/// The RDP targets only (the widget "RDP"): name and `host:port`.
pub fn rdp_items(rdp: &[OwnRdp]) -> Vec<Item> {
    rdp.iter()
        .map(|r| Item {
            group: Group::Rdp,
            choice: Choice::Rdp(r.name.clone()),
            admin: false,
            // A connection of a linked file shows its name, never its id.
            name: Text::data(tangram_config::linked_display_name(&r.name).to_owned()),
            detail: match r.host.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
                Some(h) => Text::data(crate::prompt::rdp_target(h, r.port_or_default())),
                None => t::picker::detail_no_host(),
            },
            tags: r.tags.clone(),
            tip: None,
            head: None,
        })
        .collect()
}

/// Shows the target (`user@host`) as the detail of every SSH connection (the RDP rows show theirs): the source
/// ("ssh/config", "connections.toml", PuTTY) follows it, except for a connection of a linked file, whose block head
/// already names the file.
pub fn with_targets(mut items: Vec<Item>, connections: &tangram_config::Connections) -> Vec<Item> {
    for it in &mut items {
        let Choice::Ssh { name, typed: false } = &it.choice else {
            continue;
        };
        let Ok(h) = connections.resolve_ssh(name) else {
            continue;
        };
        let target = Text::data(crate::connview::ssh_target_label(
            &h.user,
            &h.hostname,
            h.port,
        ));
        it.detail = if item_file(it).is_some() {
            target
        } else {
            t::picker::detail_target_source(
                std::mem::replace(&mut it.detail, target.clone()),
                target,
            )
        };
    }
    items
}

/// Gives the rows of sessions of PuTTY and SuperPuTTY the lines on what connecting to them leaves out.
pub fn with_unused_tips(
    mut items: Vec<Item>,
    connections: &tangram_config::Connections,
) -> Vec<Item> {
    for it in &mut items {
        if let Choice::Ssh { name, typed: false } = &it.choice {
            it.tip = crate::connview::unused_tip(&connections.foreign_unused(name));
        }
    }
    items
}

/// Sets the tags of the WSL distributions (the SSH and RDP entries carry theirs already).
pub fn with_wsl_tags(mut items: Vec<Item>, connections: &tangram_config::Connections) -> Vec<Item> {
    for it in &mut items {
        if let Choice::Wsl(name) = &it.choice {
            it.tags = connections.wsl_tags(name);
        }
    }
    items
}

/// Indices of the entries matching `filter`: a `#word` is a tag prefix (several: any of them); every other word
/// must occur in the name, the detail, a tag or the kind of entry (ignoring case). The order of the list is kept.
pub fn filter_items(items: &[Item], filter: &str) -> Vec<usize> {
    let query = tangram_config::TagQuery::parse(filter);
    let words: Vec<String> = query
        .rest
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            if !query.matches_tags(&it.tags) {
                return false;
            }
            let id = match &it.choice {
                Choice::Local(s)
                | Choice::LocalAdmin(s)
                | Choice::Wsl(s)
                | Choice::Rdp(s)
                | Choice::RdpNew(s)
                | Choice::Ssh { name: s, .. } => s,
                Choice::Many(_) => return false,
            };
            // The words of the current language (names and titles resolve when searched).
            let detail = it.detail.resolve();
            // The source "connections.toml" is still found by its former words "own" / "eigen".
            let alias = if detail.contains("connections.toml") {
                "own eigen"
            } else {
                ""
            };
            let hay = format!(
                "{} {} {} {} {} {}",
                it.name.resolve(),
                id,
                detail,
                alias,
                it.group.title().resolve(),
                tangram_config::tags_text(&it.tags)
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(i, _)| i)
        .collect()
}

/// The entry "Alle n Treffer öffnen" for the found `items` (indices into `all`): offered when a `#tag` filter is
/// typed and at least two of the matches can be opened (local shells as administrator and typed targets are not
/// part of it).
pub fn open_all_item(all: &[Item], found: &[usize], filter: &str) -> Option<Item> {
    if !tangram_config::TagQuery::parse(filter).has_tags() {
        return None;
    }
    let choices: Vec<Choice> = found
        .iter()
        .filter_map(|&i| all.get(i))
        .filter(|it| {
            matches!(
                it.choice,
                Choice::Local(_) | Choice::Wsl(_) | Choice::Ssh { .. } | Choice::Rdp(_)
            )
        })
        .map(|it| it.choice.clone())
        .collect();
    (choices.len() >= 2).then(|| Item {
        group: Group::Many,
        name: t::picker::open_all(choices.len()),
        choice: Choice::Many(choices),
        admin: false,
        detail: Text::data(String::new()),
        tags: Vec::new(),
        tip: None,
        head: None,
    })
}

/// The linked file an entry comes from (its id, lower case): from the id of the connection.
fn item_file(it: &Item) -> Option<String> {
    match &it.choice {
        Choice::Ssh { name, typed: false } | Choice::Rdp(name) => {
            tangram_config::split_linked_id(name).map(|(f, _)| f.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// The head row of the block of a linked file: its name, how many connections are shown in it and, if they are
/// not current, its state.
fn head_item(h: &crate::connview::FileHead, shown: usize) -> Item {
    let count = t::linked::head_count(shown);
    Item {
        group: Group::File,
        choice: Choice::Many(Vec::new()),
        admin: false,
        name: Text::data(h.name.clone()),
        detail: match &h.state {
            Some(s) => t::linked::head_detail(count, s.clone()),
            None => count,
        },
        tags: Vec::new(),
        tip: Some(match &h.tip {
            Some(tip) => t::dir::join_lines(tip.clone(), t::linked::tip_fold()),
            None => t::linked::tip_fold(),
        }),
        head: Some(h.id.clone()),
    }
}

/// Longest host name (DNS limit) offered as a typed target.
const MAX_TYPED_HOST: usize = 253;

/// Whether `user` is a plausible login: no blanks, quotes, slashes or the like, and never starting with `-`
/// (it must not be taken for an option anywhere).
fn valid_typed_user(user: &str) -> bool {
    !user.starts_with('-')
        && user
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | '+' | '\\'))
}

/// Whether `host` is a plausible host name, IPv4 or IPv6 address (with an optional zone `%eth0`): letters,
/// digits and `.-_:%` only, never starting with `-`.
fn valid_typed_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_TYPED_HOST
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '%'))
}

/// The entry for a typed target: `user@host[:port]` or `host:port` (also `[v6]:port`, a bare IPv6 address,
/// `ssh://...`) always, a bare host name (`server01`) only when `no_match`: nothing in the list matches it.
/// `None` for anything that is not a plausible target (blanks, odd characters, a part starting with `-`,
/// `rdp://...`, a bad port) or when an SSH entry of that name exists. Nothing is resolved here.
pub fn typed_item(items: &[Item], filter: &str, no_match: bool) -> Option<Item> {
    let t = filter.trim();
    if t.is_empty()
        || t.contains(char::is_whitespace)
        || t.starts_with('-')
        || t.starts_with('@')
        || is_rdp_input(t)
    {
        return None;
    }
    let bare = !t.contains(['@', ':']);
    if bare && !no_match {
        return None;
    }
    let target = tangram_config::parse_target(t).ok()?;
    if !valid_typed_host(&target.host) || !target.user.as_deref().is_none_or(valid_typed_user) {
        return None;
    }
    let exists = items
        .iter()
        .any(|it| matches!(&it.choice, Choice::Ssh { name, .. } if name.eq_ignore_ascii_case(t)));
    (!exists).then(|| Item {
        group: Group::Typed,
        choice: Choice::Ssh {
            name: t.to_owned(),
            // A bare name only connects; `user@host[:port]` is remembered once it works.
            typed: !bare,
        },
        admin: false,
        name: Text::data(t.to_owned()),
        detail: t::picker::detail_connect(),
        tags: Vec::new(),
        tip: None,
        head: None,
    })
}

/// Whether the input starts with `rdp://` (any case): it is meant as an RDP target, never as an SSH one.
fn is_rdp_input(t: &str) -> bool {
    t.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("rdp://"))
}

/// The entry "RDP verbinden" for a typed `rdp://[user@]host[:port]`; `None` unless the input is a valid one.
pub fn typed_rdp_item(filter: &str) -> Option<Item> {
    let t = filter.trim();
    let target = tangram_config::parse_rdp_target(t).ok()?;
    let host = if target.host.contains(':') {
        format!("[{}]", target.host)
    } else {
        target.host.clone()
    };
    let mut detail = String::new();
    if let Some(d) = &target.domain {
        detail.push_str(d);
        detail.push('\\');
    }
    if let Some(u) = &target.user {
        detail.push_str(u);
        detail.push('@');
    }
    detail.push_str(&format!("{host}:{}", target.port.unwrap_or(3389)));
    Some(Item {
        group: Group::TypedRdp,
        choice: Choice::RdpNew(t.to_owned()),
        admin: false,
        name: t::picker::connect_rdp(),
        detail: Text::data(detail),
        tags: Vec::new(),
        tip: None,
        head: None,
    })
}

/// What the picker wants after an input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerOutcome {
    /// Nothing to do (or the input was used).
    None,
    /// The block of linked file `id` was folded or unfolded: remember it for all lists (the picker stays open).
    Fold { id: String, folded: bool },
    /// Close without choosing.
    Close,
    /// Open a new terminal block with this connection.
    Choose(Choice),
}

/// What the choice of the picker is applied to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerTarget {
    /// A new terminal block opens (Alt+G, terminal widget of the sidebar); `cwd`
    /// is the start folder, used for a local choice. The connection of an existing block is
    /// never changed.
    NewBlock { cwd: Option<String> },
}

/// The open picker of one block or of a new block.
#[derive(Debug, Clone)]
pub struct ConnPicker {
    /// What the choice is applied to.
    pub target: PickerTarget,
    /// What the block runs now (marked in the list).
    current: Option<Choice>,
    items: Vec<Item>,
    filter: String,
    /// Index into the shown entries.
    selected: usize,
    /// First row shown (the list scrolls), the entry selected at the last draw, wheel rest.
    first: usize,
    seen: Option<usize>,
    wheel: f32,
    /// The list of the widget "RDP": no typed `user@host` entry (that is an SSH target); `rdp://...` is one.
    rdp_only: bool,
    /// The linked connection files: after the own connections each has a block with a head.
    files: Vec<crate::connview::FileHead>,
    /// The widget that had egui's keyboard focus when the picker took it; gets it back on Esc.
    taken_from: Option<Id>,
}

impl ConnPicker {
    /// Opens the picker with the block's current entry selected.
    pub fn new(target: PickerTarget, current: Option<Choice>, items: Vec<Item>) -> Self {
        let selected = current
            .as_ref()
            .and_then(|c| items.iter().position(|it| it.choice.same_entry(c)))
            .unwrap_or(0);
        Self {
            target,
            current,
            items,
            filter: String::new(),
            selected,
            first: 0,
            seen: None,
            wheel: 0.0,
            taken_from: None,
            rdp_only: false,
            files: Vec::new(),
        }
    }

    /// The blocks of the linked files (their heads, in the order of the list, with their folding).
    pub fn with_files(mut self, files: Vec<crate::connview::FileHead>) -> Self {
        self.files = files;
        self
    }

    /// Puts the keyboard on the filter field `fid`, also when another field has it: the picker
    /// is modal, but forms only take the focus from their own fields
    /// ([`crate::inputs::sync_focus`]), so the search field of a connections view (and the
    /// like) would keep it and get what is typed. A drop-down or menu of a field stays open.
    fn take_keyboard(&mut self, ctx: &egui::Context, fid: Id) {
        if crate::inputs::popup_open(ctx) {
            return;
        }
        let Some(other) = ctx.memory(|m| m.focused()).filter(|&f| f != fid) else {
            return;
        };
        self.taken_from.get_or_insert(other);
        ctx.memory_mut(|m| m.request_focus(fid));
        ctx.request_repaint();
    }

    /// The widget [`Self::take_keyboard`] took the focus from, for giving it back.
    pub(crate) fn taken_from(&self) -> Option<Id> {
        self.taken_from
    }

    /// The list of the widget "RDP": only RDP targets, no typed target.
    pub fn rdp_only(target: PickerTarget, items: Vec<Item>) -> Self {
        let mut p = Self::new(target, None, items);
        p.rdp_only = true;
        p
    }

    /// The filter text typed so far.
    #[cfg(test)]
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The entries shown for the current filter: the own connections as before, then a block per linked file
    /// (its head, and its connections unless it is folded). While searching, folded blocks open and blocks without
    /// a hit are left out; the widget "RDP" leaves out blocks without an RDP connection.
    pub fn shown(&self) -> Vec<Item> {
        let found = filter_items(&self.items, &self.filter);
        let mut v: Vec<Item> = typed_item(&self.items, &self.filter, found.is_empty())
            .filter(|_| !self.rdp_only)
            .into_iter()
            .collect();
        v.extend(typed_rdp_item(&self.filter));
        v.splice(0..0, open_all_item(&self.items, &found, &self.filter));
        let found: Vec<&Item> = found.iter().filter_map(|&i| self.items.get(i)).collect();
        let file_of = |it: &Item| item_file(it).filter(|f| self.files.iter().any(|h| h.id == *f));
        v.extend(
            found
                .iter()
                .filter(|it| file_of(it).is_none())
                .map(|it| (*it).clone()),
        );
        let searching = !self.filter.trim().is_empty();
        for h in &self.files {
            let members: Vec<&&Item> = found
                .iter()
                .filter(|it| file_of(it).as_deref() == Some(h.id.as_str()))
                .collect();
            if members.is_empty() && (searching || self.rdp_only) {
                continue;
            }
            v.push(head_item(h, members.len()));
            if !h.folded || searching {
                v.extend(members.into_iter().map(|it| (*it).clone()));
            }
        }
        v
    }

    /// Folds or unfolds the block of linked file `id`.
    fn toggle_file(&mut self, id: &str) -> PickerOutcome {
        match self.files.iter_mut().find(|h| h.id == id) {
            Some(h) => {
                h.folded = !h.folded;
                PickerOutcome::Fold {
                    id: id.to_owned(),
                    folded: h.folded,
                }
            }
            None => PickerOutcome::None,
        }
    }

    /// Typed text (from a text event).
    pub fn text(&mut self, text: &str) {
        let before = self.filter.len();
        self.filter.extend(text.chars().filter(|c| !c.is_control()));
        if self.filter.len() != before {
            self.selected = 0;
        }
    }

    /// A key press. Keys the picker does not use are ignored (it is modal).
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> PickerOutcome {
        let shown = self.shown();
        match key {
            egui::Key::Escape => return PickerOutcome::Close,
            egui::Key::Enter => {
                return match shown.get(self.selected) {
                    Some(Item { head: Some(id), .. }) => self.toggle_file(&id.clone()),
                    Some(it) => PickerOutcome::Choose(it.choice.clone()),
                    None => PickerOutcome::None,
                };
            }
            egui::Key::ArrowDown | egui::Key::Tab if !mods.shift => {
                if !shown.is_empty() {
                    self.selected = (self.selected + 1) % shown.len();
                }
            }
            egui::Key::ArrowUp | egui::Key::Tab => {
                if !shown.is_empty() {
                    self.selected = (self.selected + shown.len() - 1) % shown.len();
                }
            }
            // Only while the filter field has no keyboard (then they move its caret).
            egui::Key::Home => self.selected = 0,
            egui::Key::End => self.selected = shown.len().saturating_sub(1),
            _ => {}
        }
        PickerOutcome::None
    }

    /// Draws the picker at the top of `body` (the block's terminal area), moved into `area` (the
    /// window) when the block is small, and handles clicks and the wheel. Returns the outcome
    /// and the area it covers (clicks there must not reach the terminal). `active`: the block has
    /// the keyboard (the filter field then has egui's focus).
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        body: Rect,
        area: Rect,
        active: bool,
    ) -> (PickerOutcome, Rect) {
        let shown = self.shown();
        if self.selected >= shown.len() {
            self.selected = shown.len().saturating_sub(1);
        }
        // Rows: a header before each group, then its entries.
        let mut rows: Vec<Option<usize>> = Vec::new();
        let mut last_group = None;
        for (i, it) in shown.iter().enumerate() {
            // The head of a file's block is a header itself; its connections get none.
            let in_file = it.head.is_some() || last_group == Some(Group::File);
            if it.head.is_some() {
                last_group = Some(Group::File);
            }
            if !in_file && it.group != Group::Many && last_group != Some(it.group) {
                rows.push(None);
                last_group = Some(it.group);
            }
            rows.push(Some(i));
        }
        let heights: Vec<f32> = rows
            .iter()
            .map(|r| if r.is_some() { ROW_H } else { HEADER_ROW_H })
            .collect();
        let want_list = if rows.is_empty() {
            ROW_H
        } else {
            heights.iter().sum()
        };
        let chrome = ROW_H + 8.0 + 10.0 + FOOT_H;
        let want_w = (body.width() - 16.0).clamp(160.0, 420.0);
        let placed = fit::place(
            body,
            area,
            vec2(want_w, chrome + want_list),
            fit::HAlign::Center,
            8.0,
        );
        let width = placed.rect.width();
        let avail = (placed.rect.height() - chrome).max(0.0);

        // The wheel scrolls the list while the pointer is over it.
        let over = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| placed.rect.contains(p));
        if over {
            self.wheel += ui.input(|i| i.smooth_scroll_delta.y) / ROW_H;
        }
        let steps = self.wheel.trunc();
        self.wheel -= steps;
        let sel_row = rows
            .iter()
            .position(|r| *r == Some(self.selected))
            .unwrap_or(0);
        let moved = self.seen != Some(self.selected);
        self.seen = Some(self.selected);
        let mut first = self.first;
        if steps != 0.0 {
            first = (first as f32 - steps).max(0.0) as usize;
        }
        let first = fit::first_row(&heights, first, sel_row, avail, moved && steps == 0.0);
        self.first = first;
        let mut list_h = 0.0;
        let mut visible = 0;
        for h in heights.iter().skip(first) {
            if list_h + h > avail {
                break;
            }
            list_h += h;
            visible += 1;
        }
        let list_h = if rows.is_empty() { ROW_H } else { list_h };
        let rect = Rect::from_min_size(
            placed.rect.min,
            vec2(width, (chrome + list_h).min(placed.rect.height())),
        );
        let clipped_painter = ui.painter().with_clip_rect(rect);
        let p = &clipped_painter;
        p.rect_filled(rect, style::round(style::RADIUS), PANEL);
        p.rect_stroke(
            rect,
            style::round(style::RADIUS),
            Stroke::new(1.0, PANEL_BORDER),
            egui::StrokeKind::Inside,
        );

        let font = FontId::new(13.0, FontFamily::Proportional);
        let small = FontId::new(11.5, FontFamily::Proportional);
        let field = Rect::from_min_size(rect.min + vec2(8.0, 6.0), vec2(width - 16.0, ROW_H));
        // The filter is egui's text field; it has the keyboard while the picker is open.
        let fid = Id::unique(("picker-filter", ()));
        let owner = Id::unique(("picker", ()));
        let mut wui = crate::inputs::child_ui(ui, owner, rect, rect);
        let resp = wui.put(
            field,
            crate::inputs::Field::new(
                fid,
                tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(&mut self.filter),
                    // The long text where it fits, else the short one (never cut off).
                    {
                        let (long, short) = if self.rdp_only {
                            (t::picker::hint_rdp_only(), t::picker::hint_rdp_only_short())
                        } else {
                            (t::picker::hint(), t::picker::hint_short())
                        };
                        let room = field.width() - 16.0;
                        if p.layout_no_wrap_t(long.clone(), font.clone(), DIM.c())
                            .size()
                            .x
                            <= room
                        {
                            long
                        } else {
                            short
                        }
                    },
                )
                .min_size(field.size()),
            ),
        );
        if resp.changed() {
            self.selected = 0;
        }
        if active {
            self.take_keyboard(ui.ctx(), fid);
        }
        let want = if active {
            crate::inputs::Want::Field(fid)
        } else {
            crate::inputs::Want::Nothing
        };
        crate::inputs::sync_focus(ui.ctx(), owner, &[fid], want);

        let mut outcome = PickerOutcome::None;
        let mut y = field.max.y + 6.0;
        if shown.is_empty() {
            p.text_t(
                pos2(rect.min.x + 14.0, y + ROW_H / 2.0),
                Align2::LEFT_CENTER,
                t::picker::nothing_found(),
                font.clone(),
                DIM.c(),
            );
        }
        for (k, row) in rows.iter().enumerate().skip(first).take(visible) {
            let Some(n) = *row else {
                // Group header: the group of the next row.
                let group = rows
                    .get(k + 1)
                    .copied()
                    .flatten()
                    .and_then(|i| shown.get(i))
                    .map(|it| it.group);
                if let Some(g) = group {
                    crate::icons::paint(
                        p,
                        g.icon(),
                        pos2(rect.min.x + 18.0, y + HEADER_ROW_H / 2.0 + 1.0),
                        11.0,
                        DIM.c(),
                    );
                    p.text_t(
                        pos2(rect.min.x + 32.0, y + HEADER_ROW_H / 2.0 + 1.0),
                        Align2::LEFT_CENTER,
                        g.title(),
                        small.clone(),
                        DIM.c(),
                    );
                }
                y += HEADER_ROW_H;
                continue;
            };
            let Some(item) = shown.get(n) else {
                continue;
            };
            let r = Rect::from_min_size(pos2(rect.min.x + 4.0, y), vec2(width - 8.0, ROW_H));
            y += ROW_H;
            let resp = ui.interact(r, Id::unique(("conn-picker", (), k)), Sense::CLICK);
            if let Some(tip) = &item.tip {
                tangram_i18n_egui::ResponseText::on_hover_t(resp.clone(), tip);
            }
            if n == self.selected {
                p.rect_filled(r, style::round(style::RADIUS_SM), SELECTED);
            } else if resp.hovered() {
                p.rect_filled(r, style::round(style::RADIUS_SM), HOVER);
            }
            let is_current = self
                .current
                .as_ref()
                .is_some_and(|c| c.same_entry(&item.choice))
                && !matches!(item.group, Group::Typed | Group::TypedRdp);
            if is_current {
                crate::icons::paint(
                    p,
                    "check",
                    r.left_center() + vec2(14.0, 0.0),
                    12.0,
                    if n == self.selected {
                        style::accent_text()
                    } else {
                        style::accent_icon()
                    },
                );
            }
            // On the tinted selected row the secondary colour would be too faint.
            let dim = if n == self.selected {
                DIM_SELECTED.c()
            } else {
                DIM.c()
            };
            // The head of a file's block: the fold mark where the check of the current entry stands.
            if let Some(id) = &item.head {
                let folded = self.files.iter().any(|h| h.id == *id && h.folded)
                    && self.filter.trim().is_empty();
                crate::icons::paint(
                    p,
                    if folded { "caret-right" } else { "caret-down" },
                    r.left_center() + vec2(14.0, 0.0),
                    12.0,
                    dim,
                );
            }
            crate::icons::paint(
                p,
                item.group.icon(),
                r.left_center() + vec2(36.0, 0.0),
                12.0,
                dim,
            );
            let mut right = r.right_center().x - 8.0;
            // RDP targets carry a chip (the same style as the chips of the connections block).
            if matches!(item.group, Group::Rdp | Group::TypedRdp) {
                let chip =
                    style::paint_chip_right(p, right, r.center().y, &t::rdp::chip(), Tone::Info);
                right = chip.min.x - 8.0;
            }
            // A shell as administrator: the red chip of the block header.
            if item.admin {
                let (text, tone) = crate::admin::chip();
                let chip = style::paint_chip_right(p, right, r.center().y, &text, tone);
                right = chip.min.x - 8.0;
            }
            // Name, tags and detail share the rest of the row; the name comes first, then the tags,
            // the detail takes what is left (`fit_row`).
            let left = r.min.x + 52.0;
            let name = item.name.resolve();
            let detail = item.detail.resolve();
            let width =
                |text: &str, f: &FontId| p.layout_no_wrap_data(text, f.clone(), dim).size().x;
            let tags_w: f32 = item
                .tags
                .iter()
                .map(|tag| style::chip_width(p, &Text::data(tag.clone())) + 4.0)
                .sum();
            let fit = fit_row(
                width(&name, &font),
                width(&detail, &small),
                tags_w,
                left,
                right,
            );
            let shown = |text: &str, room: f32, f: &FontId| cut_to(text, room, &|t| width(t, f));
            p.with_clip_rect(r).text_t(
                pos2(left, r.center().y),
                Align2::LEFT_CENTER,
                Text::data(shown(&name, fit.name, &font)),
                font.clone(),
                TEXT.c(),
            );
            if fit.detail > 0.0 {
                p.with_clip_rect(r).text_t(
                    pos2(right, r.center().y),
                    Align2::RIGHT_CENTER,
                    Text::data(shown(&detail, fit.detail, &small)),
                    small.clone(),
                    dim,
                );
            }
            // The tags of the connection as chips before the detail, never over the name.
            if !item.tags.is_empty() {
                let tags_right = if fit.detail > 0.0 {
                    right - fit.detail - ROW_GAP
                } else {
                    right
                };
                let chips = crate::connui::paint_tag_chips(
                    &p.with_clip_rect(r),
                    tags_right,
                    r.center().y,
                    &item.tags,
                    left + fit.name + ROW_GAP,
                );
                if let Some((chip, hidden)) = chips.more {
                    let id = Id::unique(("conn-picker-tags", (), k));
                    crate::connui::more_tags_tip(ui, chip, id, &item.tags[..hidden]);
                }
            }
            if resp.clicked() {
                outcome = match &item.head {
                    Some(id) => {
                        self.selected = n;
                        self.toggle_file(&id.clone())
                    }
                    None => PickerOutcome::Choose(item.choice.clone()),
                };
            }
        }

        // The footer: the keys (the long text where it fits).
        let foot_y = rect.max.y - FOOT_H;
        p.line_segment(
            [
                pos2(rect.min.x + 1.0, foot_y),
                pos2(rect.max.x - 1.0, foot_y),
            ],
            Stroke::new(1.0, PANEL_BORDER),
        );
        let enter = Key::Enter.label();
        let esc = Key::Escape.label();
        let long = p.layout_no_wrap_t(
            t::picker::foot_long(enter.clone(), esc.clone()),
            small.clone(),
            DIM.c(),
        );
        let foot = if long.size().x <= width - 24.0 {
            long
        } else {
            p.layout_no_wrap_t(t::picker::foot_short(enter, esc), small.clone(), DIM.c())
        };
        let at = pos2(rect.min.x + 12.0, foot_y + (FOOT_H - foot.size().y) / 2.0);
        p.galley(at, foot, DIM.c());

        // A scroll bar thumb when not all rows fit.
        if first > 0 || first + visible < rows.len() {
            let top = field.max.y + 6.0;
            // The standard bar of the drawn views (5 points wide, 2 from the right edge).
            let track = Rect::from_min_max(
                pos2(rect.max.x - 7.0, top),
                pos2(rect.max.x - 2.0, (top + list_h).min(rect.max.y - 4.0)),
            );
            let total: f32 = heights.iter().sum();
            let before: f32 = heights.iter().take(first).sum();
            if total > 0.0 && track.height() > 0.0 {
                ScrollBar::new(track, list_h, total, before, (total - list_h).max(1.0)).paint(p);
            }
        }

        // A press outside closes the picker (the edit menu of its filter field counts as inside).
        let lists = crate::inputs::popup_rects(ui.ctx());
        let pressed_outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|pos| {
                    !rect.contains(pos) && !lists.iter().any(|l| l.contains(pos))
                })
        });
        if pressed_outside && outcome == PickerOutcome::None {
            outcome = PickerOutcome::Close;
        }
        (outcome, rect)
    }
}

/// Gap between the name, the tags and the detail of a picker row (points).
const ROW_GAP: f32 = 12.0;
/// Below this width the detail of a row is left out: a sliver of it is no information (as in the
/// connections block).
const MIN_DETAIL: f32 = 48.0;

/// How a picker row shares the span `left..right` (right of the icon, left of the type chips).
#[derive(Debug, Clone, Copy, PartialEq)]
struct RowFit {
    /// Room for the name; less than its width: cut with "…".
    name: f32,
    /// Room for the detail at the right end; 0: left out.
    detail: f32,
}

/// The name keeps its whole width (cut only when it alone does not fit), the tag chips (`tags_w` together)
/// come next, the detail (right-aligned) gets what is left: cut with "…", left out below [`MIN_DETAIL`]. The
/// same order as the rows of the connections block. Tags that still do not fit are counted by the chip "+N"
/// (`paint_tag_chips`).
fn fit_row(name_w: f32, detail_w: f32, tags_w: f32, left: f32, right: f32) -> RowFit {
    let name = name_w.min(right - left).max(0.0);
    let free = right - left - name - ROW_GAP;
    let tags = if tags_w > 0.0 { tags_w + ROW_GAP } else { 0.0 };
    let room = free - tags;
    let detail = if detail_w <= 0.0 || room < MIN_DETAIL.min(detail_w) {
        0.0
    } else {
        detail_w.min(room)
    };
    RowFit { name, detail }
}

/// `text` cut with "…" to `room`; nothing where not even the "…" fits, so that it never reaches under the
/// chips of a very narrow row.
fn cut_to(text: &str, room: f32, measure: &dyn Fn(&str) -> f32) -> String {
    let cut = crate::view::status::ellipsize(text, room, measure);
    if measure(&cut) <= room {
        cut
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_cut_or_left_out_but_never_wider_than_its_room() {
        let m = |t: &str| t.chars().count() as f32 * 10.0;
        assert_eq!(cut_to("server", 60.0, &m), "server");
        assert_eq!(cut_to("server", 40.0, &m), "ser…");
        assert_eq!(cut_to("server", 10.0, &m), "…");
        assert_eq!(cut_to("server", 9.0, &m), "");
        assert_eq!(cut_to("server", -30.0, &m), "");
    }

    #[test]
    fn name_tags_and_detail_never_share_space() {
        for row in (0..600).step_by(7).map(|w| w as f32) {
            for name in [0.0, 40.0, 200.0, 800.0] {
                for detail in [0.0, 30.0, 300.0] {
                    for tags in [0.0, 44.0, 260.0] {
                        let fit = fit_row(name, detail, tags, 0.0, row);
                        assert!(fit.name <= row && fit.detail <= detail);
                        // The name is cut only when it does not fit the row by itself.
                        assert_eq!(fit.name, name.min(row));
                        if fit.detail > 0.0 {
                            let tags = if tags > 0.0 { tags + ROW_GAP } else { 0.0 };
                            assert!(fit.name + ROW_GAP + tags + fit.detail <= row);
                        }
                    }
                }
            }
        }
    }
    use std::collections::BTreeMap;
    use tangram_i18n::Lang;

    fn profiles() -> Vec<ShellProfile> {
        [
            ("powershell", "Windows PowerShell"),
            ("pwsh", "PowerShell 7"),
            ("cmd", "Eingabeaufforderung"),
        ]
        .iter()
        .map(|(id, name)| ShellProfile {
            id: (*id).into(),
            name: (*name).into(),
            program: format!("{id}.exe"),
            args: vec![],
            cwd: None,
            env: BTreeMap::new(),
            builtin: true,
            admin: false,
        })
        .collect()
    }

    fn all() -> Vec<Item> {
        let wsl = vec![
            WslDistribution::new("kali-linux", true),
            WslDistribution::new("Ubuntu", false),
        ];
        let ssh = vec![
            ConnectionEntry {
                id: "server1".into(),
                name: "server1".into(),
                source: ConnectionSource::SshConfig,
                kind: ConnectionKind::Ssh,
                tags: Vec::new(),
                file: None,
            },
            ConnectionEntry {
                id: "u@build:2222".into(),
                name: "u@build:2222".into(),
                source: ConnectionSource::Own,
                kind: ConnectionKind::Ssh,
                tags: Vec::new(),
                file: None,
            },
            ConnectionEntry {
                id: "desk".into(),
                name: "desk".into(),
                source: ConnectionSource::Own,
                kind: ConnectionKind::Rdp,
                tags: Vec::new(),
                file: None,
            },
        ];
        items(&profiles(), Some("pwsh"), &wsl, &ssh, &rdp_entries())
    }

    fn rdp_entries() -> Vec<OwnRdp> {
        vec![
            OwnRdp {
                name: "desk".into(),
                host: Some("10.0.0.5".into()),
                ..OwnRdp::default()
            },
            OwnRdp {
                name: "server-2".into(),
                host: Some("srv.example".into()),
                port: Some(3390),
                ..OwnRdp::default()
            },
        ]
    }

    fn names(p: &ConnPicker) -> Vec<String> {
        p.shown()
            .into_iter()
            .map(|i| i.name.resolve_in(Lang::De))
            .collect()
    }

    #[test]
    fn list_is_grouped_with_rdp_last() {
        let it = all();
        let groups: Vec<Group> = it.iter().map(|i| i.group).collect();
        assert_eq!(
            groups,
            [
                Group::Local,
                Group::Local,
                Group::Local,
                Group::Wsl,
                Group::Wsl,
                Group::Ssh,
                Group::Ssh,
                Group::Rdp,
                Group::Rdp
            ]
        );
        assert_eq!(it[7].choice, Choice::Rdp("desk".into()));
        assert_eq!(it[7].detail.resolve_in(Lang::De), "10.0.0.5:3389");
        assert_eq!(it[8].detail.resolve_in(Lang::De), "srv.example:3390");
        assert_eq!(it[3].detail.resolve_in(Lang::De), "Standard");
        assert_eq!(it[5].detail.resolve_in(Lang::De), "ssh/config");
        assert_eq!(it[6].detail.resolve_in(Lang::De), "connections.toml");
    }

    /// The list with tags: server1 `prod web`, u@build `Test`, desk (RDP) `prod`, Ubuntu (WSL) `dev`.
    fn tagged() -> Vec<Item> {
        let mut it = all();
        for i in &mut it {
            i.tags = match &i.choice {
                Choice::Ssh { name, .. } if name == "server1" => vec!["prod".into(), "web".into()],
                Choice::Ssh { .. } => vec!["Test".into()],
                Choice::Rdp(n) if n == "desk" => vec!["prod".into()],
                Choice::Wsl(n) if n == "Ubuntu" => vec!["dev".into()],
                _ => Vec::new(),
            };
        }
        it
    }

    #[test]
    fn a_hash_word_filters_by_tag_prefix_with_or() {
        let it = tagged();
        // Indices: 0..3 local, 3 kali, 4 Ubuntu, 5 server1, 6 u@build, 7 desk, 8 server-2.
        assert_eq!(filter_items(&it, "#prod"), [5, 7]);
        assert_eq!(filter_items(&it, "#PR"), [5, 7]);
        assert_eq!(filter_items(&it, "#prod #test"), [5, 6, 7]);
        assert_eq!(filter_items(&it, "#prod serv"), [5]);
        assert_eq!(filter_items(&it, "#prod rdp"), [7]);
        assert!(filter_items(&it, "#nothing").is_empty());
        // A single # filters nothing; a plain word finds a tag too.
        assert_eq!(filter_items(&it, "#").len(), it.len());
        assert_eq!(filter_items(&it, "dev"), [4]);
    }

    #[test]
    fn the_first_entry_opens_all_matches_of_a_tag_filter() {
        let mut p = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, tagged());
        // Without a tag filter there is no such entry.
        p.text("serv");
        assert!(
            p.shown()
                .iter()
                .all(|i| !matches!(i.choice, Choice::Many(_)))
        );
        let mut p = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, tagged());
        p.text("#prod #test");
        let shown = p.shown();
        assert_eq!(shown.len(), 4, "the entry and three matches");
        assert_eq!(shown[0].name.resolve_in(Lang::De), "Alle 3 Treffer öffnen");
        assert_eq!(shown[0].name.resolve_in(Lang::En), "Open all 3 matches");
        // It is selected at once: Enter opens all.
        assert_eq!(
            p.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Choose(Choice::Many(vec![
                Choice::Ssh {
                    name: "server1".into(),
                    typed: false
                },
                Choice::Ssh {
                    name: "u@build:2222".into(),
                    typed: false
                },
                Choice::Rdp("desk".into()),
            ]))
        );
        // One match alone is not "all".
        let mut p = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, tagged());
        p.text("#dev");
        assert_eq!(p.shown().len(), 1);
    }

    #[test]
    fn filter_matches_name_id_detail_and_kind() {
        let it = all();
        assert_eq!(filter_items(&it, "power"), [0, 1]);
        assert_eq!(filter_items(&it, "PWSH"), [1]);
        assert_eq!(filter_items(&it, "kali"), [3]);
        assert_eq!(filter_items(&it, "wsl"), [3, 4]);
        assert_eq!(filter_items(&it, "ssh"), [5, 6]);
        assert_eq!(filter_items(&it, "ssh serv"), [5]);
        assert_eq!(filter_items(&it, "rdp"), [7, 8]);
        assert_eq!(filter_items(&it, "srv.example"), [8]);
        assert_eq!(filter_items(&it, "desk"), [7]);
        assert!(filter_items(&it, "zsh").is_empty());
        // The source is written as in the management list; the old words still find it.
        assert_eq!(filter_items(&it, "connections.toml"), [6]);
        assert_eq!(filter_items(&it, "own"), [6]);
        assert_eq!(filter_items(&it, "eigen"), [6]);
    }

    #[test]
    fn typed_target_is_offered_first() {
        let mut p = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, all());
        p.text("tangramtest@127.0.0.1:2222");
        assert_eq!(names(&p), ["tangramtest@127.0.0.1:2222"]);
        assert_eq!(
            p.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Choose(Choice::Ssh {
                name: "tangramtest@127.0.0.1:2222".into(),
                typed: true
            })
        );
        // A remembered target is an entry, not offered again.
        let mut p = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, all());
        p.text("u@build:2222");
        assert_eq!(names(&p), ["u@build:2222"]);
        assert_eq!(
            p.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Choose(Choice::Ssh {
                name: "u@build:2222".into(),
                typed: false
            })
        );
        // Not a target: a plain word with a match, a bad port, blanks.
        assert!(typed_item(&all(), "server1", false).is_none());
        assert!(typed_item(&all(), "a@b:0", false).is_none());
        assert!(typed_item(&all(), "a b@c", true).is_none());
        assert!(typed_item(&all(), "host:22", false).is_some());
    }

    #[test]
    fn a_bare_name_without_match_is_offered_and_only_connects() {
        let mut p = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, all());
        p.text("xyz");
        assert_eq!(names(&p), ["xyz"]);
        let shown = p.shown();
        assert_eq!(shown[0].group, Group::Typed);
        assert_eq!(
            p.key(egui::Key::Enter, egui::Modifiers::NONE),
            // Not remembered in connections.toml.
            PickerOutcome::Choose(Choice::Ssh {
                name: "xyz".into(),
                typed: false
            })
        );
        // With a match the list shows the matches only.
        let mut p = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, all());
        p.text("serv");
        assert_eq!(names(&p), ["server1", "server-2"]);
        // Host names, dotted names, IPv6 addresses.
        for ok in [
            "server01",
            "srv.example.com",
            "::1",
            "fe80::1%eth0",
            "[::1]:22",
        ] {
            assert!(typed_item(&all(), ok, true).is_some(), "{ok}");
        }
        // user@host and host:port keep their meaning (remembered once connected).
        let it = typed_item(&all(), "root@192.0.2.5", false).unwrap();
        assert!(matches!(it.choice, Choice::Ssh { typed: true, .. }));
        let it = typed_item(&all(), "box:2222", false).unwrap();
        assert!(matches!(it.choice, Choice::Ssh { typed: true, .. }));
    }

    #[test]
    fn odd_input_is_never_offered_as_a_target() {
        for bad in [
            "-oProxyCommand=x",
            "-x",
            "-o@host",
            "user@-host",
            "-u@host:22",
            "a b",
            "host/path",
            "host;rm",
            "ho\"st",
            "#tag",
            "http://host",
            "user@",
            "@host",
            "host:",
            "host:99999",
            "'quoted'",
            "rdp://host",
            "RDP://u@h",
        ] {
            assert!(typed_item(&all(), bad, true).is_none(), "{bad}");
        }
        let long = "a".repeat(300);
        assert!(typed_item(&all(), &long, true).is_none());
    }

    #[test]
    fn right_column_has_no_profile_ids_and_marks_the_default_shell() {
        let it = all();
        let detail = |i: usize| it[i].detail.resolve_in(Lang::De);
        assert_eq!(detail(0), "", "powershell");
        assert_eq!(detail(1), "Standard", "pwsh is the set default");
        assert_eq!(detail(2), "", "cmd");
        // The ID still filters.
        assert_eq!(filter_items(&it, "pwsh"), [1]);
        assert_eq!(it[1].detail.resolve_in(Lang::En), "Default");
    }

    #[test]
    fn keys_move_filter_and_choose() {
        let none = egui::Modifiers::NONE;
        let current = Some(Choice::Local("cmd".into()));
        let mut k = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, current, all());
        // Starts on the current entry.
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Local("cmd".into()))
        );
        k.key(egui::Key::ArrowDown, none);
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Wsl("kali-linux".into()))
        );
        k.key(egui::Key::End, none);
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Rdp("server-2".into()))
        );
        k.key(egui::Key::ArrowUp, none);
        k.key(egui::Key::ArrowUp, none);
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Ssh {
                name: "u@build:2222".into(),
                typed: false
            })
        );
        // Wraps around.
        k.key(egui::Key::End, none);
        k.key(egui::Key::ArrowDown, none);
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Local("powershell".into()))
        );

        // Typing filters and selects the first hit.
        k.text("serv");
        assert_eq!(k.filter(), "serv");
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Ssh {
                name: "server1".into(),
                typed: false
            })
        );
        // Editing the filter is egui's text field; the picker leaves Backspace alone.
        k.key(egui::Key::Backspace, none);
        assert_eq!(k.filter(), "serv");
        k.filter.clear();

        // No hit: Enter connects to the name; Esc closes; control characters are not typed. Text that is no
        // host name offers nothing.
        k.text("xyz\u{8}");
        assert_eq!(k.filter(), "xyz");
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Ssh {
                name: "xyz".into(),
                typed: false
            })
        );
        k.filter = "x/y".into();
        assert_eq!(k.key(egui::Key::Enter, none), PickerOutcome::None);
        assert_eq!(k.key(egui::Key::Escape, none), PickerOutcome::Close);
    }

    #[test]
    fn current_ssh_entry_is_selected() {
        let current = Some(Choice::Ssh {
            name: "SERVER1".into(),
            typed: false,
        });
        let mut k = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, current, all());
        assert_eq!(
            k.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Choose(Choice::Ssh {
                name: "server1".into(),
                typed: false
            })
        );
    }

    #[test]
    fn choice_to_spec() {
        let local = BlockSpec::terminal("pwsh")
            .with_cwd(Some("C:\\x".into()))
            .with_zoom(121);
        let ssh = spec_for(
            Some(&local),
            &Choice::Ssh {
                name: " web ".into(),
                typed: false,
            },
        );
        assert_eq!(
            ssh,
            BlockSpec::terminal("pwsh")
                .with_connection(Connection::Ssh { name: "web".into() })
                .with_zoom(121)
        );
        let wsl = spec_for(Some(&ssh), &Choice::Wsl("kali-linux".into()));
        assert!(matches!(
            &wsl,
            BlockSpec::Terminal { connection: Connection::Wsl { distro }, cwd: None, profile, .. }
                if distro == "kali-linux" && profile == "pwsh"
        ));
        // Back to a local shell: that profile, the directory of the local block is kept.
        let back = spec_for(Some(&local), &Choice::Local("cmd".into()));
        assert!(matches!(
            &back,
            BlockSpec::Terminal { connection: Connection::Local, profile, cwd: Some(d), zoom_percent: 121, run: None, .. }
                if profile == "cmd" && d == "C:\\x"
        ));
        assert_eq!(
            Choice::of_spec(Some(&ssh)),
            Some(Choice::Ssh {
                name: "web".into(),
                typed: false
            })
        );
        // No current block: defaults.
        assert_eq!(
            spec_for(None, &Choice::Local("cmd".into())),
            BlockSpec::terminal("cmd")
        );
    }

    #[test]
    fn every_local_shell_has_an_admin_entry_unless_it_is_one_already() {
        let mut shells = profiles();
        shells[1].admin = true;
        let items = admin_items(&shells);
        let ids: Vec<&Choice> = items.iter().map(|i| &i.choice).collect();
        assert_eq!(
            ids,
            [
                &Choice::LocalAdmin("powershell".into()),
                &Choice::LocalAdmin("cmd".into())
            ]
        );
        assert!(items.iter().all(|i| i.group == Group::Local));
        assert_eq!(
            items[0].name.resolve_in(tangram_i18n::Lang::De),
            "Windows PowerShell als Administrator"
        );
        // Found by the word "Administrator" as well.
        assert_eq!(
            filter_items(&items, "administrator").len(),
            items.len(),
            "{:?}",
            items.iter().map(|i| i.name.resolve()).collect::<Vec<_>>()
        );
        // All of them, and the profile that always runs as administrator, carry the red chip.
        assert!(items.iter().all(|i| i.admin));
        let all = super::items(&shells, None, &[], &[], &[]);
        let marked: Vec<bool> = all.iter().map(|i| i.admin).collect();
        let want: Vec<bool> = shells
            .iter()
            .map(|p| p.admin && crate::admin::supported())
            .collect();
        assert_eq!(marked[..shells.len()], want[..]);
    }

    #[test]
    fn an_admin_entry_gives_an_admin_block_in_the_same_folder() {
        let spec = new_block_spec(Some("C:\\work"), &Choice::LocalAdmin("cmd".into()));
        assert!(matches!(
            &spec,
            BlockSpec::Terminal { connection: Connection::Local, profile, cwd: Some(d), admin: true, .. }
                if profile == "cmd" && d == "C:\\work"
        ));
        assert_eq!(
            Choice::of_spec(Some(&spec)),
            Some(Choice::LocalAdmin("cmd".into()))
        );
        // The normal entry stays a normal shell; the two are different entries.
        let normal = new_block_spec(None, &Choice::Local("cmd".into()));
        assert!(matches!(normal, BlockSpec::Terminal { admin: false, .. }));
        assert!(!Choice::Local("cmd".into()).same_entry(&Choice::LocalAdmin("cmd".into())));
    }

    #[test]
    fn new_block_from_the_widget_list() {
        // Local: the chosen profile and the widget's folder; remote: home folder, no widget folder.
        assert!(matches!(
            new_block_spec(Some("C:\\work"), &Choice::Local("cmd".into())),
            BlockSpec::Terminal { connection: Connection::Local, profile, cwd: Some(d), .. }
                if profile == "cmd" && d == "C:\\work"
        ));
        assert!(matches!(
            new_block_spec(None, &Choice::Ssh { name: "web".into(), typed: false }),
            BlockSpec::Terminal { connection: Connection::Ssh { name }, cwd: None, run_as: None, .. }
                if name == "web"
        ));
    }

    #[test]
    fn rdp_choice_opens_an_rdp_block() {
        assert_eq!(
            new_block_spec(Some("C:\\work"), &Choice::Rdp("desk".into())),
            BlockSpec::Rdp {
                connection: "desk".into()
            }
        );
        let spec = BlockSpec::Rdp {
            connection: "desk".into(),
        };
        assert_eq!(
            Choice::of_spec(Some(&spec)),
            Some(Choice::Rdp("desk".into()))
        );
        let none = egui::Modifiers::NONE;
        let mut k = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, all());
        k.text("srv");
        assert_eq!(
            k.key(egui::Key::Enter, none),
            PickerOutcome::Choose(Choice::Rdp("server-2".into()))
        );
    }

    #[test]
    fn rdp_widget_list_shows_only_rdp_targets() {
        let target = PickerTarget::NewBlock { cwd: None };
        let mut k = ConnPicker::rdp_only(target, rdp_items(&rdp_entries()));
        assert_eq!(names(&k), ["desk", "server-2"]);
        // A typed `user@host` is an SSH target: not offered here.
        k.text("u@build:2222");
        assert!(k.shown().is_empty());
        assert_eq!(
            k.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::None
        );
        k.filter.clear();
        k.text("srv");
        assert_eq!(names(&k), ["server-2"]);
        assert_eq!(
            k.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Choose(Choice::Rdp("server-2".into()))
        );
        // No RDP target: an empty list.
        assert!(rdp_items(&[]).is_empty());
    }

    #[test]
    fn typed_rdp_target_is_offered_in_the_list_and_in_the_rdp_widget() {
        let none = egui::Modifiers::NONE;
        let target = PickerTarget::NewBlock { cwd: None };
        for mut k in [
            ConnPicker::new(target.clone(), None, all()),
            ConnPicker::rdp_only(target.clone(), rdp_items(&rdp_entries())),
        ] {
            k.text(r"RDP://CORP\bob@[::1]:3391");
            let shown = k.shown();
            // Only the RDP entry: never also a bogus SSH one.
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].group, Group::TypedRdp);
            assert_eq!(shown[0].name.resolve_in(Lang::De), "RDP verbinden");
            assert_eq!(shown[0].detail.resolve_in(Lang::De), r"CORP\bob@[::1]:3391");
            assert_eq!(
                k.key(egui::Key::Enter, none),
                PickerOutcome::Choose(Choice::RdpNew(r"RDP://CORP\bob@[::1]:3391".into()))
            );
        }
        let mut k = ConnPicker::new(target, None, all());
        k.text("rdp://u@h");
        assert_eq!(k.shown()[0].detail.resolve_in(Lang::De), "u@h:3389");
    }

    #[test]
    fn invalid_rdp_input_is_no_entry_and_plain_user_at_host_stays_ssh() {
        let target = PickerTarget::NewBlock { cwd: None };
        let mut k = ConnPicker::new(target.clone(), None, all());
        for bad in ["rdp://", "rdp://u@", "rdp://h:0", "rdp://h:abc"] {
            k.filter.clear();
            k.text(bad);
            assert!(typed_rdp_item(bad).is_none(), "{bad}");
            assert!(k.shown().is_empty(), "{bad}");
        }
        // `user@host` without the scheme: SSH in the list, nothing in the RDP widget.
        assert!(typed_rdp_item("u@h:22").is_none());
        let mut k = ConnPicker::new(target, None, all());
        k.text("u@h:22");
        assert_eq!(k.shown()[0].group, Group::Typed);
        assert!(typed_item(&all(), "rdp://u@h:22", true).is_none());
    }

    fn file_head(id: &str, name: &str, folded: bool) -> crate::connview::FileHead {
        crate::connview::FileHead {
            count: 0,
            id: id.into(),
            name: name.into(),
            folded,
            state: None,
            problem: false,
            tip: None,
            extra: Default::default(),
        }
    }

    /// Own entries, then two linked files: "Team" (`abc`) with an SSH and an RDP connection of the same name and
    /// an empty file "Leer" (`zzz`).
    fn with_files(folded: bool) -> ConnPicker {
        let linked = |name: &str, tags: &[&str]| ConnectionEntry {
            id: tangram_config::linked_id("abc", name),
            name: name.into(),
            source: ConnectionSource::Linked,
            kind: ConnectionKind::Ssh,
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            file: Some(tangram_config::LinkedRef {
                id: "abc".into(),
                name: "Team".into(),
            }),
        };
        let own = ConnectionEntry {
            id: "mine".into(),
            name: "mine".into(),
            source: ConnectionSource::Own,
            kind: ConnectionKind::Ssh,
            tags: vec!["prod".into()],
            file: None,
        };
        let rdp = vec![
            OwnRdp {
                name: "pc".into(),
                ..OwnRdp::default()
            },
            OwnRdp {
                name: tangram_config::linked_id("abc", "db"),
                host: Some("win.test".into()),
                ..OwnRdp::default()
            },
        ];
        let items = items(
            &[],
            None,
            &[],
            &[own, linked("db", &[]), linked("app", &["prod"])],
            &rdp,
        );
        ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, items).with_files(vec![
            file_head("abc", "Team", folded),
            file_head("zzz", "Leer", false),
        ])
    }

    #[test]
    fn linked_files_get_a_block_after_the_own_entries() {
        let p = with_files(false);
        assert_eq!(names(&p), ["mine", "pc", "Team", "db", "app", "db", "Leer"]);
        let shown = p.shown();
        assert_eq!(shown[2].head.as_deref(), Some("abc"));
        assert_eq!(shown[2].detail.resolve_in(Lang::En), "3 connections");
        // The empty file keeps its head.
        assert_eq!(shown[6].head.as_deref(), Some("zzz"));
        // Folded: only the heads; the filter opens it and leaves out blocks without a hit, `#tag` across blocks.
        let mut p = with_files(true);
        assert_eq!(names(&p), ["mine", "pc", "Team", "Leer"]);
        p.text("#prod");
        assert_eq!(names(&p), ["Alle 2 Treffer öffnen", "mine", "Team", "app"]);
    }

    #[test]
    fn enter_or_a_click_on_a_head_folds_its_block_and_keeps_the_list_open() {
        let mut p = with_files(false);
        p.selected = 2;
        assert_eq!(
            p.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Fold {
                id: "abc".into(),
                folded: true
            }
        );
        assert_eq!(names(&p), ["mine", "pc", "Team", "Leer"]);
        assert_eq!(
            p.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Fold {
                id: "abc".into(),
                folded: false
            }
        );
        // A connection of the block is chosen as before (by its id).
        p.selected = 3;
        assert_eq!(
            p.key(egui::Key::Enter, egui::Modifiers::NONE),
            PickerOutcome::Choose(Choice::Ssh {
                name: "team:abc/db".into(),
                typed: false
            })
        );
    }

    #[test]
    fn the_rdp_widget_shows_only_blocks_with_an_rdp_connection() {
        let rdp = vec![OwnRdp {
            name: tangram_config::linked_id("abc", "db"),
            ..OwnRdp::default()
        }];
        let p = ConnPicker::rdp_only(PickerTarget::NewBlock { cwd: None }, rdp_items(&rdp))
            .with_files(vec![
                file_head("abc", "Team", false),
                file_head("zzz", "Leer", false),
            ]);
        assert_eq!(names(&p), ["Team", "db"]);
    }

    #[test]
    fn the_name_comes_first_then_the_tags_then_the_detail() {
        // Everything fits.
        assert_eq!(
            fit_row(100.0, 80.0, 40.0, 0.0, 400.0),
            RowFit {
                name: 100.0,
                detail: 80.0
            }
        );
        // The detail is cut to what name and tags leave: 400 - 200 - 12 - (40 + 12) = 136.
        assert_eq!(
            fit_row(200.0, 300.0, 40.0, 0.0, 400.0),
            RowFit {
                name: 200.0,
                detail: 136.0
            }
        );
        // Less than a few letters' room: the detail is left out, the tags keep their place.
        assert_eq!(fit_row(300.0, 300.0, 40.0, 0.0, 400.0).detail, 0.0);
        // A short detail shows whenever it fits whole.
        assert_eq!(fit_row(300.0, 30.0, 0.0, 0.0, 400.0).detail, 30.0);
        // A name wider than the row is cut to it; nothing else is shown.
        assert_eq!(
            fit_row(900.0, 80.0, 40.0, 50.0, 400.0),
            RowFit {
                name: 350.0,
                detail: 0.0
            }
        );
        // No room at all.
        assert_eq!(
            fit_row(100.0, 80.0, 0.0, 400.0, 300.0),
            RowFit {
                name: 0.0,
                detail: 0.0
            }
        );
    }

    #[test]
    fn the_picker_takes_the_keyboard_from_another_field() {
        let ctx = egui::Context::default();
        let other = Id::unique("some-search-field");
        let fid = Id::unique(("picker-filter", ()));
        let mut picker = ConnPicker::new(PickerTarget::NewBlock { cwd: None }, None, Vec::new());
        let mut text = String::new();
        let mut frame = |picker: &mut ConnPicker, open: bool, focus_other: bool| {
            let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let resp = ui.add(egui::TextEdit::singleline(&mut text).id(other));
                if focus_other {
                    resp.request_focus();
                }
                if open {
                    picker.paint(ui, area, area, true);
                }
            });
            out.textures_delta.clear();
        };
        frame(&mut picker, false, true);
        assert_eq!(ctx.memory(|m| m.focused()), Some(other));
        frame(&mut picker, true, false);
        assert_eq!(ctx.memory(|m| m.focused()), Some(fid));
        assert_eq!(picker.taken_from(), Some(other));
    }
}
