//! The state of one connections block (`ConnView`) and its selection, list and button logic.

use super::{
    Anchor, Btn, BtnAct, Confirm, ConnCmd, EditForm, FileHead, Focus, ImportState, ListCtx, MRow,
    ManageItem, OpenItem, OpenRow, Section, SelKey, SessionRow, Target, fold_key, multi,
    open_items, tags,
};
use crate::sesslist::SessionsPanel;
use crate::tabchoice::TabChoice;
use std::collections::{BTreeMap, BTreeSet};
use tangram_config::{ConnectionKind, ConnectionSource, WslDistribution};
use tangram_i18n::{Text, t};
use tangram_ssh::ConnectionKey;

/// State of one connections block.
#[derive(Debug, Clone)]
pub(crate) struct ConnView {
    pub section: Section,
    pub open_sel: usize,
    pub manage_sel: usize,
    pub search: String,
    /// The whole text of the search field is marked (read from egui's field state at each drawing): a
    /// further Ctrl+A then chooses all connections found.
    pub search_all_marked: bool,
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
    /// The choice of the list view just made with the switch; it counts until the setting shows the same.
    pub flat_local: Option<bool>,
    /// An entry of "Verwalten" to select as soon as the list shows it (after saving), and how many frames to wait.
    pub select_pending: Option<(String, u8)>,
    /// Names (lower case) of the connections just imported: they are chosen as soon as the list shows them, and how
    /// many frames to wait.
    pub select_imported: Option<(Vec<String>, u8)>,
    /// "Importieren …": the file dialog, then the preview.
    pub import: Option<ImportState>,
    /// The connections chosen with Ctrl/Shift in "Verwalten" (empty: just the one with the keyboard position).
    pub picked: BTreeSet<SelKey>,
    /// Where a Shift range starts (the connection chosen last).
    pub pick_anchor: Option<SelKey>,
    /// Blocks of linked files folded or unfolded here (file id -> folded); it counts until the app shows the same.
    pub file_folds: BTreeMap<String, bool>,
    /// How many of the buttons of "Verwalten" the last frame showed in the row; the rest are in the "⋯" menu.
    pub inline_buttons: usize,
    /// The keyboard asked for the "⋯" menu (opened when the row is painted next).
    pub more_open: bool,
}

impl Default for ConnView {
    fn default() -> Self {
        Self {
            // "Verwalten" comes first and is what a new block shows.
            section: Section::Manage,
            open_sel: 0,
            manage_sel: 0,
            search: String::new(),
            search_all_marked: false,
            focus: Focus::List,
            inline_buttons: usize::MAX,
            more_open: false,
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
            flat_local: None,
            select_pending: None,
            select_imported: None,
            import: None,
            picked: BTreeSet::new(),
            pick_anchor: None,
            file_folds: BTreeMap::new(),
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

    /// The rows of "Verwalten": connections without a tag, then one section per tag, then the blocks of the
    /// linked files (see `tags::rows`).
    pub fn manage_rows(&self, cx: &ListCtx) -> Vec<MRow> {
        let query = tangram_config::TagQuery::parse(&self.search);
        tags::rows(
            cx.manage,
            cx.visible,
            &tags::RowsCx {
                folded: &self.folded_tags,
                query: &query,
                searching: !self.search.trim().is_empty(),
                flat: self.flat(cx),
                files: &self.heads(cx),
            },
        )
    }

    /// The heads of the blocks of the linked files with the folding done here.
    pub fn heads(&self, cx: &ListCtx) -> Vec<FileHead> {
        cx.files
            .iter()
            .map(|h| {
                let mut h = h.clone();
                if let Some(f) = self.file_folds.get(&h.id) {
                    h.folded = *f;
                }
                h
            })
            .collect()
    }

    /// The linked file of the selected head row of "Verwalten".
    pub fn selected_file(&self, cx: &ListCtx) -> Option<String> {
        match self.manage_rows(cx).get(self.manage_sel)? {
            MRow::File { id, .. } => Some(id.clone()),
            _ => None,
        }
    }

    /// The linked file the selection is in: its head, a tag group of its block, or one of its connections.
    pub fn file_of_selection(&self, cx: &ListCtx) -> Option<String> {
        self.selected_file(cx)
            .or_else(|| self.selected_tag(cx).and_then(|(_, f)| f))
            .or_else(|| {
                self.selected_manage(cx)
                    .and_then(|i| i.entry.file.as_ref())
                    .map(|f| f.id.clone())
            })
    }

    /// Folds or unfolds the block of linked file `id`; the app remembers it for all lists.
    pub fn toggle_file(&mut self, id: &str, cx: &ListCtx) -> Option<ConnCmd> {
        let folded = !self.heads(cx).iter().find(|h| h.id == id)?.folded;
        self.file_folds.insert(id.to_owned(), folded);
        Some(ConnCmd::FoldFile {
            id: id.to_owned(),
            folded,
        })
    }

    /// The list of "Verwalten" is flat: the choice just made, else the setting.
    pub fn flat(&self, cx: &ListCtx) -> bool {
        self.flat_local.unwrap_or(cx.flat)
    }

    /// The switch of the list view: shows the list in the new view with the same connection selected, and
    /// asks the app to remember the choice.
    pub fn set_flat(&mut self, flat: bool, cx: &ListCtx) -> Option<ConnCmd> {
        if self.flat(cx) == flat {
            return None;
        }
        // With the kind: an SSH and an RDP connection of the same name in a linked file have the same id.
        let keep = self
            .selected_manage(cx)
            .map(|i| (i.entry.id.clone(), i.entry.kind));
        self.flat_local = Some(flat);
        if let Some((id, kind)) = keep {
            self.select_entry(&id, Some(kind), cx);
        } else {
            self.manage_sel = 0;
        }
        Some(ConnCmd::SetFlat(flat))
    }

    /// Selects the connection `id` (of `kind`, if given) in "Verwalten" and scrolls it into view: opens the tag
    /// section it is in and clears a search that hides it (then `false`: the list shows it with the next frame).
    pub fn select_entry(&mut self, id: &str, kind: Option<ConnectionKind>, cx: &ListCtx) -> bool {
        let Some(item) = cx.manage.iter().position(|i| {
            i.entry.id.eq_ignore_ascii_case(id) && kind.is_none_or(|k| i.entry.kind == k)
        }) else {
            return false;
        };
        if !cx.visible.contains(&item) {
            self.search.clear();
            return false;
        }
        let file = cx.manage[item]
            .entry
            .file
            .as_ref()
            .map(|f| f.id.to_lowercase());
        for tag in &cx.manage[item].entry.tags {
            self.folded_tags
                .remove(&tags::fold_key(tag, file.as_deref()));
        }
        if let Some(f) = file {
            self.file_folds.insert(f, false);
        }
        let rows = self.manage_rows(cx);
        let Some(row) = rows
            .iter()
            .position(|r| matches!(r, MRow::Entry { idx, .. } if *idx == item))
        else {
            return false;
        };
        self.manage_sel = row;
        self.reveal = true;
        true
    }

    /// After saving: `id` is selected as soon as the changed list shows it.
    pub fn select_after_save(&mut self, id: &str) {
        self.section = Section::Manage;
        self.select_pending = Some((id.to_owned(), 3));
    }

    /// After an import: the imported connections `names` are chosen (several: as a multiple choice, so they can be
    /// tagged or copied into a connection file together) and the first one is scrolled into view.
    pub fn select_after_import(&mut self, names: &[String]) {
        self.section = Section::Manage;
        self.select_imported = Some((names.iter().map(|n| n.to_lowercase()).collect(), 3));
    }

    /// Like [`Self::select_after_save`] for a connection written into a linked file: it shows up once the
    /// reading thread has read the file again, which takes a few frames more.
    pub fn select_after_file_write(&mut self, id: &str) {
        self.section = Section::Manage;
        self.select_pending = Some((id.to_owned(), 120));
    }

    /// The name of the selected tag row of "Verwalten" and the linked file whose block it is in.
    pub fn selected_tag(&self, cx: &ListCtx) -> Option<(String, Option<String>)> {
        match self.manage_rows(cx).get(self.manage_sel)? {
            MRow::Tag { name, file, .. } => Some((name.clone(), file.clone())),
            MRow::Entry { .. } | MRow::File { .. } => None,
        }
    }

    /// Folds or unfolds the section of `tag` (in the block of linked file `file`).
    pub fn toggle_tag(&mut self, tag: &str, file: Option<&str>) {
        let key = fold_key(tag, file);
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

    pub(super) fn set_selected(&mut self, i: usize, cx: &ListCtx) {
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

    /// Chooses the connections of the last import once the list has them.
    fn choose_imported(&mut self, cx: &ListCtx) {
        let Some((names, tries)) = self.select_imported.take() else {
            return;
        };
        let found: Vec<&ManageItem> = cx
            .manage
            .iter()
            .filter(|i| {
                i.entry.source == ConnectionSource::Own
                    && matches!(i.entry.kind, ConnectionKind::Ssh | ConnectionKind::Rdp)
                    && names.contains(&i.entry.name.to_lowercase())
            })
            .collect();
        let Some(first) = found.first() else {
            if tries > 0 {
                self.select_imported = Some((names, tries - 1));
            }
            return;
        };
        let (id, kind) = (first.entry.id.clone(), first.entry.kind);
        let keys: BTreeSet<SelKey> = found.iter().map(|i| multi::sel_key(&i.entry)).collect();
        if !self.select_entry(&id, Some(kind), cx) {
            // A search hid them (now cleared) or the list is one frame behind: look again.
            if tries > 0 {
                self.select_imported = Some((names, tries - 1));
            }
            return;
        }
        if keys.len() >= 2 {
            self.pick_anchor = keys.iter().next().cloned();
            self.picked = keys;
        }
    }

    /// Keeps the selection inside the lists (they change under it). In "Offen" it stays on the same connection
    /// or session when sessions come and go; when that one is gone, on its connection, else at its place.
    pub fn clamp(&mut self, cx: &ListCtx) {
        if self.flat_local == Some(cx.flat) {
            // The setting shows what the switch chose.
            self.flat_local = None;
        }
        // The app shows the folding of a block that was chosen here.
        self.file_folds
            .retain(|id, folded| cx.files.iter().any(|h| h.id == *id && h.folded != *folded));
        if let Some((id, tries)) = self.select_pending.take()
            && !self.select_entry(&id, None, cx)
            && tries > 0
        {
            self.select_pending = Some((id, tries - 1));
        }
        self.choose_imported(cx);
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
        self.keep_picked(cx);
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

    /// The one chosen connection of "Verwalten": the row with the keyboard position, or the single connection chosen
    /// with Ctrl while the keyboard position moved on (Ctrl+Arrow).
    pub fn selected_manage<'a>(&self, cx: &ListCtx<'a>) -> Option<&'a ManageItem> {
        if self.picked.len() == 1 {
            return self.picked_items(cx).into_iter().next();
        }
        match self.manage_rows(cx).get(self.manage_sel)? {
            MRow::Entry { idx, .. } => cx.manage.get(*idx),
            MRow::Tag { .. } | MRow::File { .. } => None,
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
            primary: false,
            tip: None,
        };
        match self.section {
            Section::Secrets => Vec::new(),
            Section::Open if cx.open.is_empty() => {
                // Nothing to act on: the next step is to open a connection.
                vec![btn(t::conn::btn_open_connection(), BtnAct::GoManage, true)]
            }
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
                // After the fixed ones, so their places do not move when a connection goes down.
                if row.is_some_and(|r| cx.last_of(r).is_some()) {
                    v.push(btn(t::sesswatch::connect_show(), BtnAct::ConnectShow, true));
                }
                v.extend(spread);
                v
            }
            Section::Manage => self.manage_buttons(cx),
        }
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
