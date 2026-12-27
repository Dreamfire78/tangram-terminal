//! The vocabulary of the block's state: sections, keyboard focus, buttons, the data of one frame (`ListCtx`) and what the app has to do afterwards (`ConnCmd`).

use super::{
    FileHead, Link, ManageItem, OpenRow, RemoveMode, Target, ValidateCtx, multi, tags, team_file,
};
use crate::sesslast::{LastMap, LastSessions, name_key};
use crate::sessmanage::Purpose;
use crate::tabchoice::{OpenWhat, TabDest};
use tangram_config::{Connections, OwnSsh, TeamKind};
use tangram_i18n::{Text, t};
use tangram_ssh::ConnectionKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Open,
    Manage,
    /// The secrets used for the login: the same content as settings -> Geheimnisse.
    Secrets,
}

impl Section {
    /// The section left (`false`) or right (`true`) of this one; `secrets`: the tab "Geheimnisse" exists.
    /// The order of the tabs is "Verwalten", "Offen", "Geheimnisse".
    pub(super) fn neighbour(self, forward: bool, secrets: bool) -> Section {
        match (self, forward) {
            (Section::Manage, true) => Section::Open,
            (Section::Open, true) if secrets => Section::Secrets,
            (Section::Open, false) => Section::Manage,
            (Section::Secrets, false) => Section::Open,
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
    /// Connect the selected connection in a tab of its own (menu only).
    ConnectNewTab,
    /// A new own connection from the values of the selected one (menu only).
    Duplicate,
    /// To the tab "Verwalten" (the button of the empty list "Offen").
    GoManage,
    /// "Importieren …": connections from a MobaXterm file, PuTTY or SuperPuTTY.
    Import,
    /// "Als eigene Verbindung übernehmen": the form of a new own connection with the values of the selected
    /// session of PuTTY or SuperPuTTY.
    Adopt,
    /// "n bearbeiten …": the form of all selected connections.
    EditMany,
    /// Fold or unfold the block of the selected linked file.
    ToggleFile,
    /// "Verbindungsdatei einbinden …": the settings page with the form to link a file.
    LinkFile,
    /// "Verbindungsdateien verwalten …": the settings page with the list of linked files.
    ManageFiles,
    /// "n löschen …": the question before deleting the selected connections.
    DeleteMany,
    /// "Auswahl aufheben": back to the one connection with the keyboard position.
    ClearSelection,
    /// "In Verbindungsdatei kopieren …" of own connections.
    CopyToFile,
    /// "Verbinden und anzeigen": the durable sessions last seen on a connection that is not up.
    ConnectShow,
}

impl BtnAct {
    /// The text of the entry in the context menu of a row; `None`: not offered there.
    pub fn menu_label(self) -> Option<Text> {
        Some(match self {
            BtnAct::Connect => t::conn::menu_connect(),
            BtnAct::ConnectNewTab => t::conn::menu_connect_new_tab(),
            BtnAct::Edit => t::conn::menu_edit(),
            BtnAct::Duplicate => t::conn::menu_duplicate(),
            BtnAct::Adopt => t::putty::adopt(),
            BtnAct::Delete => t::conn::menu_delete(),
            BtnAct::RemoveOverrides => t::conn::menu_remove_overrides(),
            BtnAct::ForgetPassword => t::conn::btn_forget(),
            BtnAct::OpenBlock => t::conn::menu_open_block(),
            BtnAct::Reconnect => t::conn::menu_reconnect(),
            BtnAct::Disconnect => t::conn::menu_disconnect(),
            BtnAct::CopyToFile => t::teamwrite::btn_copy(),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Btn {
    /// Text of the button.
    pub label: Text,
    pub act: BtnAct,
    pub enabled: bool,
    pub danger: bool,
    /// The main button of the row (filled with the accent colour).
    pub primary: bool,
    /// Why a disabled button cannot be used (its tooltip).
    pub tip: Option<Text>,
}

impl<'a> ListCtx<'a> {
    /// The sessions last seen on the connection of an "Open" row that is not up.
    pub fn last_of(&self, row: &OpenRow) -> Option<&'a LastSessions> {
        match &row.target {
            Target::Ssh { name, .. } if row.link != Link::Up => self.last.get(&name_key(name)),
            _ => None,
        }
    }
}

/// The data the lists show this frame.
pub(crate) struct ListCtx<'a> {
    pub open: &'a [OpenRow],
    /// The durable sessions last seen on connections that are not up.
    pub last: &'a LastMap,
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
    /// The setting `window.connections_flat`: the list of "Verwalten" is flat (no sections per tag).
    pub flat: bool,
    /// The setting `window.superputty_folder` (where "Importieren …" looks for SuperPuTTY).
    pub superputty_folder: &'a str,
    /// The linked connection files, in the order of their blocks (empty: none linked).
    pub files: &'a [FileHead],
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
    /// A new block with this connection in a new tab ("In neuem Tab verbinden").
    OpenNewTab(Target),
    /// Remember the choice of the list view of "Verwalten": `true` flat, `false` grouped by tags.
    SetFlat(bool),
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
    /// Append the checked sessions of the import preview to `connections.toml`.
    ImportApply(Vec<tangram_config::mobaxterm::ImportEntry>),
    /// Write the changes of the form of several connections (one write); `skipped`: the selected ones that
    /// cannot be changed.
    SaveMany {
        ops: Vec<tangram_config::BatchOp>,
        skipped: usize,
    },
    /// Delete several connections (after the question).
    DeleteMany(multi::DeleteMany),
    /// Remember that the block of linked file `id` is folded (or not), for all lists.
    FoldFile {
        id: String,
        folded: bool,
    },
    /// Show the form to link a connection file (settings, "Verbindungen").
    LinkFile,
    /// Show the list of linked connection files (settings, "Verbindungen").
    ManageFiles,
    /// Write the overrides of a connection of a linked file (with the password binding).
    SaveTeam(Box<TeamSave>),
    /// Write changes into linked file `file` (on a thread of its own: the file may be on a network drive);
    /// `form`: the open form waits for the result.
    WriteTeam {
        file: String,
        changes: Vec<tangram_config::TeamChange>,
        form: bool,
    },
    /// Change several connections of linked files for everyone: one write per file (`(file, changes)`).
    WriteTeamMany(Vec<(String, Vec<tangram_config::TeamChange>)>),
    /// Copy own connections into a linked file or a new one.
    CopyToTeam {
        dest: team_file::CopyDest,
        entries: Vec<tangram_config::TeamEntry>,
        same: team_file::SameName,
        /// The own connections the copies were made from, when they are removed after the file was written.
        remove_own: Option<team_file::MoveOwn>,
    },
    /// Remove the own overrides of a connection of a linked file (and the binding of its password).
    RemoveTeamOverrides {
        kind: TeamKind,
        id: String,
    },
}

/// What the form of the overrides of a connection of a linked file saves. An override that sets nothing is
/// removed. `bind`: the password binding follows the secret (bound to the target after saving, removed without a
/// secret); otherwise it stays as it is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TeamSave {
    Ssh {
        entry: OwnSsh,
        bind: bool,
    },
    Rdp {
        entry: tangram_config::OwnRdp,
        password: crate::rdpcred::PasswordChange,
        one_shot: crate::rdpcred::OneShotChange,
        forget_pin: Option<(String, u16)>,
        bind: bool,
    },
}
